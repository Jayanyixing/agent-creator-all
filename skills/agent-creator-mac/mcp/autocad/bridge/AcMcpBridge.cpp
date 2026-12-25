// AcMcpBridge.cpp - Native AutoCAD for Mac Live Desktop Bridge (CRX)
//
// Exposes a local Unix Domain Socket JSON-RPC bridge inside AutoCAD for Mac
// (2027 / arm64) so MCP tools can inspect and edit live open drawings, read
// active selections, manage document tabs, and run undo-grouped AutoLISP
// directly in AutoCAD's command/application context without GUI scripting.
//
// Two execution engines:
//   - run_lisp  : Runs in AutoCAD's real command fiber via sendStringToExecute,
//                 supporting full (command ...) calls (LINE, CIRCLE, HATCH,
//                 DIMLINEAR, ZOOM, PLOT, QSAVE, DXFOUT, UNDO BEGIN/END) with
//                 non-blocking focus-safe execution and structured JSON output.
//   - eval_fast : Synchronous acedEvaluateLisp in command context (~10-30ms)
//                 for pure AutoLISP queries & entget/entmake/ssget operations.

#include <atomic>
#include <chrono>
#include <cmath>
#include <condition_variable>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <cwchar>
#include <fstream>
#include <memory>
#include <mutex>
#include <sstream>
#include <string>
#include <thread>
#include <unordered_map>
#include <vector>

#include <dispatch/dispatch.h>
#include <errno.h>
#include <mach-o/dyld.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <unistd.h>

// ---------------------------------------------------------------------------
// Minimal AutoCAD 2027 for Mac ObjectARX / CRX ABI declarations
// Verified directly against libaccore.dylib & libacdb.dylib (arm64).
// ---------------------------------------------------------------------------

namespace AcRx {
    enum AppMsgCode {
        kNullMsg = 0,
        kInitAppMsg = 1,
        kUnloadAppMsg = 2,
        kLoadDwgMsg = 3,
        kUnloadDwgMsg = 4,
    };
    enum AppRetCode {
        kRetOK = 0,
        kRetError = 1,
    };
}

struct resbuf {
    resbuf* rbnext;
    short restype;
    union {
        double rpoint[3];
        double rreal;
        short rint;
        wchar_t* rstring;
        int32_t rlong;
        int64_t mnInt64;
        intptr_t rlname[2];
    } resval;
};

static constexpr short kRTREAL    = 5001;
static constexpr short kRTPOINT   = 5002;
static constexpr short kRTSHORT   = 5003;
static constexpr short kRTANG     = 5004;
static constexpr short kRTSTR     = 5005;
static constexpr short kRTENAME   = 5006;
static constexpr short kRTPICKS   = 5007;
static constexpr short kRTORINT   = 5008;
static constexpr short kRT3DPOINT = 5009;
static constexpr short kRTLONG    = 5010;
static constexpr short kRTVOID    = 5014;
static constexpr short kRTLB      = 5016;
static constexpr short kRTLE      = 5017;
static constexpr short kRTDOTE    = 5018;
static constexpr short kRTNIL     = 5019;
static constexpr short kRTT       = 5021;
static constexpr short kRTINT64   = 5031;
static constexpr int   kRTNORM    = 5100;

class AcApDocument;

class AcApDocManager {
public:
    int appContextCloseDocument(AcApDocument* pDoc);
    int beginExecuteInCommandContext(void (*funcPtr)(void*), void* pData);
    int beginExecuteInApplicationContext(void (*funcPtr)(void*), void* pData);
};

class AcApImpDocumentIterator {
public:
    virtual ~AcApImpDocumentIterator();
    bool done() const;
    void step();
    AcApDocument* document();
};

class AcApDocImpDocument {
public:
    const wchar_t* fileName() const;
    const wchar_t* docTitle() const;
    bool isReadOnly() const;
};

class AcApDocImpManager {
public:
    static AcApDocImpManager* acDocMgrObj();
    int documentCount() const;
    AcApDocument* curDocument() const;
    AcApImpDocumentIterator* newAcApDocumentIterator();
    int activateDocument(AcApDocument* pAcTargetDocument, bool bPassScript);
    int appContextNewDocument(const wchar_t* pszTemplateName);
    int appContextOpenDocument(const wchar_t* pszDrawingName);
    int appContextCloseDocumentImp(AcApDocument* pDoc);
    int sendStringToExecute(AcApDocument* pAcTargetDocument,
                            const wchar_t* pszExecute,
                            bool bActivate,
                            bool bWrapUpInactiveDoc,
                            bool bEchoString);
};

AcApDocManager* acDocManagerPtr();
int acutPrintf(const wchar_t* fmt, ...);
void acrxRegisterAppMDIAware(void* appId);
int acutRelRb(resbuf* pRb);
int acedGetVar(const wchar_t* sym, resbuf* result);
int acedEvaluateLisp(const wchar_t* expr, resbuf*& result);
int acedSSGetFirst(resbuf** gset, resbuf** pset);
int acedSSLength(const long long* sname, int* len);
int acedSSName(const long long* sname, int i, long long* entres);
int acedSSFree(const long long* sname);
resbuf* acdbEntGet(const long long* ent);
int acedDefun(const wchar_t* sname, int nFuncNum);
int acedRegFunc(int (*fhdl)(), int fcode);
resbuf* acedGetArgs();
int acedRetT();

// ---------------------------------------------------------------------------
// UTF-8 <-> UTF-32 (macOS wchar_t) helpers
// ---------------------------------------------------------------------------

static std::wstring utf8_to_wide(const std::string& s) {
    std::wstring out;
    out.reserve(s.size());
    size_t i = 0;
    const size_t n = s.size();
    while (i < n) {
        unsigned char c = static_cast<unsigned char>(s[i]);
        uint32_t cp = 0;
        if (c < 0x80) {
            cp = c;
            i += 1;
        } else if ((c & 0xE0) == 0xC0 && i + 1 < n) {
            cp = ((c & 0x1F) << 6) | (static_cast<unsigned char>(s[i + 1]) & 0x3F);
            i += 2;
        } else if ((c & 0xF0) == 0xE0 && i + 2 < n) {
            cp = ((c & 0x0F) << 12) |
                 ((static_cast<unsigned char>(s[i + 1]) & 0x3F) << 6) |
                 (static_cast<unsigned char>(s[i + 2]) & 0x3F);
            i += 3;
        } else if ((c & 0xF8) == 0xF0 && i + 3 < n) {
            cp = ((c & 0x07) << 18) |
                 ((static_cast<unsigned char>(s[i + 1]) & 0x3F) << 12) |
                 ((static_cast<unsigned char>(s[i + 2]) & 0x3F) << 6) |
                 (static_cast<unsigned char>(s[i + 3]) & 0x3F);
            i += 4;
        } else {
            cp = 0xFFFD;
            i += 1;
        }
        out.push_back(static_cast<wchar_t>(cp));
    }
    return out;
}

static std::string wide_to_utf8(const wchar_t* ws) {
    if (!ws) return "";
    std::string out;
    for (const wchar_t* p = ws; *p; ++p) {
        uint32_t cp = static_cast<uint32_t>(*p);
        if (cp < 0x80) {
            out.push_back(static_cast<char>(cp));
        } else if (cp < 0x800) {
            out.push_back(static_cast<char>(0xC0 | (cp >> 6)));
            out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        } else if (cp < 0x10000) {
            out.push_back(static_cast<char>(0xE0 | (cp >> 12)));
            out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
            out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        } else if (cp <= 0x10FFFF) {
            out.push_back(static_cast<char>(0xF0 | (cp >> 18)));
            out.push_back(static_cast<char>(0x80 | ((cp >> 12) & 0x3F)));
            out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
            out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        } else {
            out.append("\xEF\xBF\xBD");
        }
    }
    return out;
}

// ---------------------------------------------------------------------------
// Minimal JSON serializer & flat request parser
// ---------------------------------------------------------------------------

static std::string json_escape(const std::string& s) {
    std::string out;
    out.reserve(s.size() + 2);
    out.push_back('"');
    for (unsigned char c : s) {
        switch (c) {
            case '"':  out += "\\\""; break;
            case '\\': out += "\\\\"; break;
            case '\b': out += "\\b"; break;
            case '\f': out += "\\f"; break;
            case '\n': out += "\\n"; break;
            case '\r': out += "\\r"; break;
            case '\t': out += "\\t"; break;
            default:
                if (c < 0x20) {
                    char buf[8];
                    std::snprintf(buf, sizeof(buf), "\\u%04x", c);
                    out += buf;
                } else {
                    out.push_back(static_cast<char>(c));
                }
        }
    }
    out.push_back('"');
    return out;
}

static std::string json_double(double v) {
    if (!std::isfinite(v)) return "null";
    char buf[64];
    std::snprintf(buf, sizeof(buf), "%.12g", v);
    return buf;
}

struct JsonValue {
    enum Type { Null, Bool, Int, Double, String } type = Null;
    bool bval = false;
    int64_t ival = 0;
    double dval = 0.0;
    std::string sval;
};

struct JsonObject {
    std::vector<std::pair<std::string, JsonValue>> fields;

    const JsonValue* get(const std::string& k) const {
        for (const auto& kv : fields) {
            if (kv.first == k) return &kv.second;
        }
        return nullptr;
    }

    std::string get_str(const std::string& k, const std::string& def = "") const {
        const auto* v = get(k);
        return (v && v->type == JsonValue::String) ? v->sval : def;
    }

    bool get_bool(const std::string& k, bool def = false) const {
        const auto* v = get(k);
        return (v && v->type == JsonValue::Bool) ? v->bval : def;
    }

    int64_t get_int(const std::string& k, int64_t def = 0) const {
        const auto* v = get(k);
        if (!v) return def;
        if (v->type == JsonValue::Int) return v->ival;
        if (v->type == JsonValue::Double) return static_cast<int64_t>(v->dval);
        return def;
    }
};

class JsonParser {
    const std::string& s_;
    size_t pos_ = 0;

    void skip_ws() {
        while (pos_ < s_.size() &&
               (s_[pos_] == ' ' || s_[pos_] == '\t' || s_[pos_] == '\r' || s_[pos_] == '\n')) {
            ++pos_;
        }
    }

    bool parse_hex4(uint32_t& out) {
        if (pos_ + 4 > s_.size()) return false;
        out = 0;
        for (int i = 0; i < 4; ++i) {
            char c = s_[pos_++];
            out <<= 4;
            if (c >= '0' && c <= '9') out |= (c - '0');
            else if (c >= 'a' && c <= 'f') out |= (c - 'a' + 10);
            else if (c >= 'A' && c <= 'F') out |= (c - 'A' + 10);
            else return false;
        }
        return true;
    }

    static void append_utf8(std::string& out, uint32_t cp) {
        if (cp < 0x80) out.push_back(static_cast<char>(cp));
        else if (cp < 0x800) {
            out.push_back(static_cast<char>(0xC0 | (cp >> 6)));
            out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        } else if (cp < 0x10000) {
            out.push_back(static_cast<char>(0xE0 | (cp >> 12)));
            out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
            out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        } else if (cp <= 0x10FFFF) {
            out.push_back(static_cast<char>(0xF0 | (cp >> 18)));
            out.push_back(static_cast<char>(0x80 | ((cp >> 12) & 0x3F)));
            out.push_back(static_cast<char>(0x80 | ((cp >> 6) & 0x3F)));
            out.push_back(static_cast<char>(0x80 | (cp & 0x3F)));
        }
    }

    bool parse_string(std::string& out) {
        skip_ws();
        if (pos_ >= s_.size() || s_[pos_] != '"') return false;
        ++pos_;
        out.clear();
        while (pos_ < s_.size()) {
            char c = s_[pos_++];
            if (c == '"') return true;
            if (c == '\\') {
                if (pos_ >= s_.size()) return false;
                char esc = s_[pos_++];
                switch (esc) {
                    case '"':  out.push_back('"'); break;
                    case '\\': out.push_back('\\'); break;
                    case '/':  out.push_back('/'); break;
                    case 'b':  out.push_back('\b'); break;
                    case 'f':  out.push_back('\f'); break;
                    case 'n':  out.push_back('\n'); break;
                    case 'r':  out.push_back('\r'); break;
                    case 't':  out.push_back('\t'); break;
                    case 'u': {
                        uint32_t cp = 0;
                        if (!parse_hex4(cp)) return false;
                        if (cp >= 0xD800 && cp <= 0xDBFF && pos_ + 6 <= s_.size() &&
                            s_[pos_] == '\\' && s_[pos_ + 1] == 'u') {
                            pos_ += 2;
                            uint32_t low = 0;
                            if (!parse_hex4(low)) return false;
                            cp = 0x10000 + (((cp - 0xD800) << 10) | (low - 0xDC00));
                        }
                        append_utf8(out, cp);
                        break;
                    }
                    default:
                        return false;
                }
            } else {
                out.push_back(c);
            }
        }
        return false;
    }

    bool skip_nested() {
        skip_ws();
        if (pos_ >= s_.size()) return false;
        char open = s_[pos_];
        char close = (open == '{') ? '}' : ']';
        int depth = 0;
        bool in_str = false;
        while (pos_ < s_.size()) {
            char c = s_[pos_++];
            if (in_str) {
                if (c == '\\') { if (pos_ < s_.size()) ++pos_; }
                else if (c == '"') in_str = false;
            } else {
                if (c == '"') in_str = true;
                else if (c == open) ++depth;
                else if (c == close) { if (--depth == 0) return true; }
            }
        }
        return false;
    }

    bool parse_value(JsonValue& val) {
        skip_ws();
        if (pos_ >= s_.size()) return false;
        char c = s_[pos_];
        if (c == '"') {
            val.type = JsonValue::String;
            return parse_string(val.sval);
        }
        if (c == 't' && s_.compare(pos_, 4, "true") == 0) {
            pos_ += 4;
            val.type = JsonValue::Bool;
            val.bval = true;
            return true;
        }
        if (c == 'f' && s_.compare(pos_, 5, "false") == 0) {
            pos_ += 5;
            val.type = JsonValue::Bool;
            val.bval = false;
            return true;
        }
        if (c == 'n' && s_.compare(pos_, 4, "null") == 0) {
            pos_ += 4;
            val.type = JsonValue::Null;
            return true;
        }
        if (c == '{' || c == '[') {
            val.type = JsonValue::Null;
            return skip_nested();
        }
        if (c == '-' || (c >= '0' && c <= '9')) {
            size_t start = pos_;
            bool is_float = false;
            if (s_[pos_] == '-') ++pos_;
            while (pos_ < s_.size() && s_[pos_] >= '0' && s_[pos_] <= '9') ++pos_;
            if (pos_ < s_.size() && s_[pos_] == '.') {
                is_float = true;
                ++pos_;
                while (pos_ < s_.size() && s_[pos_] >= '0' && s_[pos_] <= '9') ++pos_;
            }
            if (pos_ < s_.size() && (s_[pos_] == 'e' || s_[pos_] == 'E')) {
                is_float = true;
                ++pos_;
                if (pos_ < s_.size() && (s_[pos_] == '+' || s_[pos_] == '-')) ++pos_;
                while (pos_ < s_.size() && s_[pos_] >= '0' && s_[pos_] <= '9') ++pos_;
            }
            std::string num = s_.substr(start, pos_ - start);
            if (is_float) {
                val.type = JsonValue::Double;
                val.dval = std::strtod(num.c_str(), nullptr);
            } else {
                val.type = JsonValue::Int;
                val.ival = std::strtoll(num.c_str(), nullptr, 10);
            }
            return true;
        }
        return false;
    }

public:
    explicit JsonParser(const std::string& s) : s_(s) {}

    bool parse_object(JsonObject& obj) {
        skip_ws();
        if (pos_ >= s_.size() || s_[pos_] != '{') return false;
        ++pos_;
        skip_ws();
        if (pos_ < s_.size() && s_[pos_] == '}') {
            ++pos_;
            return true;
        }
        while (pos_ < s_.size()) {
            std::string key;
            if (!parse_string(key)) return false;
            skip_ws();
            if (pos_ >= s_.size() || s_[pos_] != ':') return false;
            ++pos_;
            JsonValue val;
            if (!parse_value(val)) return false;
            obj.fields.emplace_back(std::move(key), std::move(val));
            skip_ws();
            if (pos_ >= s_.size()) return false;
            if (s_[pos_] == '}') {
                ++pos_;
                return true;
            }
            if (s_[pos_] != ',') return false;
            ++pos_;
        }
        return false;
    }
};

// ---------------------------------------------------------------------------
// resbuf -> JSON serializer (recursive, handles lists & dotted pairs)
// ---------------------------------------------------------------------------

static std::string serialize_rb_node(const resbuf*& cur);

static std::string serialize_rb_list(const resbuf*& cur) {
    cur = cur->rbnext; // skip RTLB
    std::string out = "[";
    bool first = true;
    // In ObjectARX resbuf chains, a proper list ends with RTLE (5017) and a
    // dotted pair (a . b) ends with RTDOTE (5018).
    while (cur && cur->restype != kRTLE && cur->restype != kRTDOTE) {
        if (!first) out += ",";
        out += serialize_rb_node(cur);
        first = false;
    }
    if (cur && (cur->restype == kRTLE || cur->restype == kRTDOTE)) {
        cur = cur->rbnext;
    }
    out += "]";
    return out;
}

static std::string serialize_rb_node(const resbuf*& cur) {
    if (!cur) return "null";
    short t = cur->restype;
    if (t == kRTLB) {
        return serialize_rb_list(cur);
    }
    std::string res;
    switch (t) {
        case kRTREAL:
        case kRTANG:
            res = json_double(cur->resval.rreal);
            break;
        case kRTPOINT:
            res = "[" + json_double(cur->resval.rpoint[0]) + "," +
                  json_double(cur->resval.rpoint[1]) + "]";
            break;
        case kRT3DPOINT:
            res = "[" + json_double(cur->resval.rpoint[0]) + "," +
                  json_double(cur->resval.rpoint[1]) + "," +
                  json_double(cur->resval.rpoint[2]) + "]";
            break;
        case kRTSHORT:
        case kRTORINT:
            res = std::to_string(cur->resval.rint);
            break;
        case kRTLONG:
            res = std::to_string(cur->resval.rlong);
            break;
        case kRTINT64:
            res = std::to_string(cur->resval.mnInt64);
            break;
        case kRTSTR:
            res = json_escape(wide_to_utf8(cur->resval.rstring));
            break;
        case kRTT:
            res = "true";
            break;
        case kRTNIL:
        case kRTVOID:
            res = "null";
            break;
        case kRTENAME: {
            char buf[64];
            std::snprintf(buf, sizeof(buf), "{\"ename\":\"0x%lx\"}",
                          static_cast<unsigned long>(cur->resval.rlname[0]));
            res = buf;
            break;
        }
        case kRTPICKS:
            res = "{\"pickset\":true}";
            break;
        default: {
            char buf[64];
            std::snprintf(buf, sizeof(buf), "{\"dxf_type\":%d}", static_cast<int>(t));
            res = buf;
            break;
        }
    }
    cur = cur->rbnext;
    return res;
}

static std::string resbuf_to_json(const resbuf* rb) {
    if (!rb) return "null";
    const resbuf* cur = rb;
    std::string first = serialize_rb_node(cur);
    if (!cur) return first;
    std::string arr = "[" + first;
    while (cur) {
        arr += ",";
        arr += serialize_rb_node(cur);
    }
    arr += "]";
    return arr;
}

static std::string resbuf_to_json_array(const resbuf* rb) {
    if (!rb || rb->restype == kRTNIL || rb->restype == kRTVOID) return "[]";
    if (rb->restype == kRTLB) return resbuf_to_json(rb);
    std::string arr = "[";
    const resbuf* cur = rb;
    bool first = true;
    while (cur) {
        if (!first) arr += ",";
        arr += serialize_rb_node(cur);
        first = false;
    }
    arr += "]";
    return arr;
}

// ---------------------------------------------------------------------------
// Helpers for document metadata & temp LISP file execution
// ---------------------------------------------------------------------------

static std::string doc_to_json(AcApDocImpDocument* d, bool is_active, int idx) {
    if (!d) return "null";
    std::ostringstream oss;
    oss << "{"
        << "\"index\":" << idx << ","
        << "\"file_name\":" << json_escape(wide_to_utf8(d->fileName())) << ","
        << "\"doc_title\":" << json_escape(wide_to_utf8(d->docTitle())) << ","
        << "\"is_readonly\":" << (d->isReadOnly() ? "true" : "false") << ","
        << "\"is_active\":" << (is_active ? "true" : "false")
        << "}";
    return oss.str();
}

static int get_sysvar_int(const wchar_t* name, int def = -1) {
    resbuf rb{};
    if (acedGetVar(name, &rb) == kRTNORM) {
        if (rb.restype == kRTSHORT) return rb.resval.rint;
        if (rb.restype == kRTLONG) return rb.resval.rlong;
    }
    return def;
}

static int get_cmdactive() {
    return get_sysvar_int(L"CMDACTIVE", -1);
}

static std::string escape_lisp_string(const std::string& s) {
    std::string out;
    out.reserve(s.size() + 8);
    for (char c : s) {
        if (c == '\\') out += "\\\\";
        else if (c == '"') out += "\\\"";
        else out.push_back(c);
    }
    return out;
}

static inline bool lisp_eval_ok(int rc) {
    return rc == 1 || rc == kRTNORM;
}

// ---------------------------------------------------------------------------
// Request dispatch infrastructure
// ---------------------------------------------------------------------------

static std::atomic<uint64_t> g_req_seq{0};
static std::string g_exec_path;
static std::string g_socket_path;
static std::atomic<bool> g_running{false};
static int g_listen_fd = -1;
static std::thread g_server_thread;
static std::mutex g_lisp_exec_mu; // serialize run_lisp jobs cleanly
static std::mutex g_pending_mu;
static std::unordered_map<uint64_t, std::shared_ptr<struct Job>> g_pending_jobs;

struct Job {
    std::string method;
    JsonObject req;

    std::mutex mu;
    std::condition_variable cv;
    bool done = false;
    std::atomic<bool> cancelled{false};
    std::string response_json;

    // For run_lisp command-fiber handoff
    std::string runner_lsp_path;

    void finish(std::string json) {
        {
            std::lock_guard<std::mutex> lk(mu);
            if (!done) {
                response_json = std::move(json);
                done = true;
            }
        }
        cv.notify_all();
    }
};

struct JobHolder {
    std::shared_ptr<Job> job;
};

static std::string make_error_json(const std::string& msg) {
    return "{\"ok\":false,\"error\":" + json_escape(msg) + "}";
}

// AutoLISP-callable native C++ callback: (_acmcp_report seq_str val err emitted)
// Invoked directly inside AutoCAD's command fiber at the end of run_lisp:
//   - Zero extra beginExecuteInCommandContext calls -> ZERO Undo stack pollution!
//   - Zero pickfirst selection clearing!
//   - Native UTF-32 resbuf -> exact UTF-8 JSON with instant CV wakeup!
static int acmcp_report_callback() {
    resbuf* args = acedGetArgs();
    const resbuf* cur = args;
    if (!cur || cur->restype != kRTSTR || !cur->resval.rstring) {
        acedRetT();
        return kRTNORM;
    }
    std::string seq_str = wide_to_utf8(cur->resval.rstring);
    cur = cur->rbnext;

    uint64_t seq = std::strtoull(seq_str.c_str(), nullptr, 10);

    // Arg 2: value (any LISP value, including nested lists / dotted pairs)
    std::string result_json = cur ? serialize_rb_node(cur) : "null";

    // Arg 3: error string or nil
    std::string lisp_err;
    if (cur) {
        if (cur->restype == kRTSTR && cur->resval.rstring) {
            lisp_err = wide_to_utf8(cur->resval.rstring);
        }
        cur = cur->rbnext;
    }

    // Arg 4: emitted list or nil
    std::string emitted_json = "[]";
    if (cur && cur->restype != kRTNIL && cur->restype != kRTVOID) {
        if (cur->restype == kRTLB) {
            emitted_json = serialize_rb_node(cur);
        } else {
            emitted_json = "[" + serialize_rb_node(cur) + "]";
        }
    }

    std::shared_ptr<Job> job;
    {
        std::lock_guard<std::mutex> lk(g_pending_mu);
        auto it = g_pending_jobs.find(seq);
        if (it != g_pending_jobs.end()) {
            job = it->second;
            g_pending_jobs.erase(it);
        }
    }

    if (job) {
        std::ostringstream out;
        if (!lisp_err.empty()) {
            out << "{\"ok\":false,\"error\":" << json_escape(lisp_err)
                << ",\"emitted\":" << emitted_json << "}";
        } else {
            out << "{\"ok\":true,\"result\":" << result_json
                << ",\"emitted\":" << emitted_json << "}";
        }
        job->finish(out.str());
    }

    acedRetT();
    return kRTNORM;
}

static void register_lisp_callbacks() {
    acedDefun(L"_acmcp_report", 1);
    acedRegFunc(acmcp_report_callback, 1);
}

// Pure-LISP fast evaluator inside Command Context (NO interactive (command ...) calls!)
static void cmd_ctx_eval_fast(void* pData) {
    std::unique_ptr<JobHolder> holder(static_cast<JobHolder*>(pData));
    auto job = holder->job;
    if (job->cancelled.load()) return;

    const std::string code = job->req.get_str("code");
    const uint64_t seq = ++g_req_seq;

    char tmp_path[128];
    std::snprintf(tmp_path, sizeof(tmp_path), "/tmp/acmcp_fast_%d_%llu.lsp",
                  static_cast<int>(getpid()), static_cast<unsigned long long>(seq));
    {
        std::ofstream ofs(tmp_path, std::ios::binary | std::ios::trunc);
        if (!ofs) {
            job->finish(make_error_json("Failed to create temp LISP file"));
            return;
        }
        ofs.write("\xEF\xBB\xBF", 3); // UTF-8 BOM guarantees Unicode load regardless of locale
        ofs.write(code.data(), static_cast<std::streamsize>(code.size()));
        ofs << "\n";
    }

    std::string escaped_path = escape_lisp_string(tmp_path);
    std::ostringstream wrapper;
    wrapper << "(progn "
            << "(setq _acmcp_emitted nil _acmcp_err nil) "
            << "(setq _acmcp_sl (getvar \"SECURELOAD\")) "
            << "(setvar \"SECURELOAD\" 0) "
            << "(defun cad-emit (s) "
            << "  (setq _acmcp_emitted (cons (if (= (type s) 'STR) s (vl-princ-to-string s)) _acmcp_emitted)) s) "
            << "(setq _acmcp_raw (vl-catch-all-apply 'load (list \"" << escaped_path << "\"))) "
            << "(setvar \"SECURELOAD\" _acmcp_sl) "
            << "(if (vl-catch-all-error-p _acmcp_raw) "
            << "  (progn (setq _acmcp_err (vl-catch-all-error-message _acmcp_raw)) nil) "
            << "  _acmcp_raw))";

    std::wstring wwrapper = utf8_to_wide(wrapper.str());
    resbuf* eval_rb = nullptr;
    int eval_rc = acedEvaluateLisp(wwrapper.c_str(), eval_rb);
    std::string result_json = resbuf_to_json(eval_rb);
    if (eval_rb) acutRelRb(eval_rb);

    ::unlink(tmp_path);

    std::string lisp_err;
    resbuf* err_rb = nullptr;
    if (lisp_eval_ok(acedEvaluateLisp(L"_acmcp_err", err_rb)) && err_rb) {
        if (err_rb->restype == kRTSTR && err_rb->resval.rstring) {
            lisp_err = wide_to_utf8(err_rb->resval.rstring);
        }
    }
    if (err_rb) acutRelRb(err_rb);

    std::string emitted_json = "[]";
    resbuf* em_rb = nullptr;
    if (lisp_eval_ok(acedEvaluateLisp(L"(if _acmcp_emitted (reverse _acmcp_emitted) nil)", em_rb)) && em_rb) {
        emitted_json = resbuf_to_json_array(em_rb);
    }
    if (em_rb) acutRelRb(em_rb);

    std::ostringstream out;
    if (!lisp_err.empty()) {
        out << "{\"ok\":false,\"error\":" << json_escape(lisp_err)
            << ",\"emitted\":" << emitted_json << "}";
    } else if (!lisp_eval_ok(eval_rc)) {
        out << "{\"ok\":false,\"error\":\"acedEvaluateLisp failed with code " << eval_rc << "\""
            << ",\"emitted\":" << emitted_json << "}";
    } else {
        out << "{\"ok\":true,\"result\":" << result_json
            << ",\"emitted\":" << emitted_json << "}";
    }
    job->finish(out.str());
}

// Helper to locate an open document by path, title, or index
static AcApDocument* find_doc(AcApDocImpManager* mgr, const JsonObject& req) {
    if (!mgr) return nullptr;
    const std::string target_path = req.get_str("path");
    const std::string target_title = req.get_str("title");
    const bool has_index = req.get("index") != nullptr;
    const int64_t target_idx = req.get_int("index", -1);

    if (target_path.empty() && target_title.empty() && !has_index) {
        return mgr->curDocument();
    }

    AcApDocument* found = nullptr;
    auto* it = mgr->newAcApDocumentIterator();
    int idx = 0;
    while (it && !it->done()) {
        AcApDocument* raw = it->document();
        auto* d = reinterpret_cast<AcApDocImpDocument*>(raw);
        if (d) {
            std::string fn = wide_to_utf8(d->fileName());
            std::string title = wide_to_utf8(d->docTitle());
            if ((has_index && idx == target_idx) ||
                (!target_path.empty() && fn == target_path) ||
                (!target_title.empty() && title == target_title)) {
                found = raw;
                break;
            }
        }
        ++idx;
        it->step();
    }
    delete it;
    return found;
}

static std::string read_live_selection_json(int max_entities) {
    resbuf* gset = nullptr;
    resbuf* pset = nullptr;
    int rc = acedSSGetFirst(&gset, &pset);
    if (rc != kRTNORM) {
        if (gset) acutRelRb(gset);
        if (pset) acutRelRb(pset);
        return "{\"ok\":true,\"count\":0,\"returned\":0,\"truncated\":false,\"entities\":[]}";
    }

    // Prefer pickfirst selection set (pset); fall back to gripped set (gset)
    resbuf* chosen = (pset && pset->restype == kRTPICKS) ? pset
                   : ((gset && gset->restype == kRTPICKS) ? gset : nullptr);

    std::ostringstream oss;
    if (!chosen) {
        if (gset) acutRelRb(gset);
        if (pset) acutRelRb(pset);
        return "{\"ok\":true,\"count\":0,\"returned\":0,\"truncated\":false,\"entities\":[]}";
    }

    long long ss[2] = {
        static_cast<long long>(chosen->resval.rlname[0]),
        static_cast<long long>(chosen->resval.rlname[1]),
    };
    int total = 0;
    acedSSLength(ss, &total);
    int limit = total < max_entities ? total : max_entities;
    if (limit < 0) limit = 0;

    oss << "{\"ok\":true,\"count\":" << total
        << ",\"returned\":" << limit
        << ",\"truncated\":" << (total > limit ? "true" : "false")
        << ",\"entities\":[";

    for (int i = 0; i < limit; ++i) {
        if (i > 0) oss << ",";
        long long en[2] = {0, 0};
        if (acedSSName(ss, i, en) != kRTNORM) {
            oss << "{}";
            continue;
        }
        resbuf* ed = acdbEntGet(en);
        std::string handle, tp, layer, txt, blk;
        bool has_color = false, has_p10 = false, has_p11 = false, has_rad = false, has_verts = false;
        int color = 0, verts = 0;
        double p10[3] = {0, 0, 0}, p11[3] = {0, 0, 0}, rad = 0.0;

        for (resbuf* cur = ed; cur; cur = cur->rbnext) {
            switch (cur->restype) {
                case 0:  if (cur->resval.rstring) tp = wide_to_utf8(cur->resval.rstring); break;
                case 5:  if (cur->resval.rstring) handle = wide_to_utf8(cur->resval.rstring); break;
                case 8:  if (cur->resval.rstring) layer = wide_to_utf8(cur->resval.rstring); break;
                case 1:  if (cur->resval.rstring) txt = wide_to_utf8(cur->resval.rstring); break;
                case 2:  if (cur->resval.rstring) blk = wide_to_utf8(cur->resval.rstring); break;
                case 62: color = cur->resval.rint; has_color = true; break;
                case 10:
                    if (!has_p10) {
                        p10[0] = cur->resval.rpoint[0];
                        p10[1] = cur->resval.rpoint[1];
                        p10[2] = cur->resval.rpoint[2];
                        has_p10 = true;
                    }
                    break;
                case 11:
                    if (!has_p11) {
                        p11[0] = cur->resval.rpoint[0];
                        p11[1] = cur->resval.rpoint[1];
                        p11[2] = cur->resval.rpoint[2];
                        has_p11 = true;
                    }
                    break;
                case 40: rad = cur->resval.rreal; has_rad = true; break;
                case 90: verts = cur->resval.rlong; has_verts = true; break;
                default: break;
            }
        }
        if (ed) acutRelRb(ed);

        oss << "{\"handle\":" << json_escape(handle)
            << ",\"type\":" << json_escape(tp)
            << ",\"layer\":" << json_escape(layer);
        if (has_color) oss << ",\"color\":" << color;
        if (!txt.empty()) oss << ",\"text\":" << json_escape(txt);
        if (!blk.empty()) oss << ",\"block_name\":" << json_escape(blk);
        if (has_p10) {
            oss << ",\"point_10\":[" << json_double(p10[0]) << ","
                << json_double(p10[1]) << "," << json_double(p10[2]) << "]";
        }
        if (has_p11) {
            oss << ",\"point_11\":[" << json_double(p11[0]) << ","
                << json_double(p11[1]) << "," << json_double(p11[2]) << "]";
        }
        if (has_rad && (tp == "CIRCLE" || tp == "ARC" || tp == "TEXT" || tp == "MTEXT")) {
            oss << ",\"radius_or_height\":" << json_double(rad);
        }
        if (has_verts && tp == "LWPOLYLINE") {
            oss << ",\"vertex_count\":" << verts;
        }
        oss << "}";
    }
    oss << "]}";

    if (pset && pset->restype == kRTPICKS) {
        long long ps[2] = {static_cast<long long>(pset->resval.rlname[0]),
                           static_cast<long long>(pset->resval.rlname[1])};
        acedSSFree(ps);
    }
    if (gset && gset->restype == kRTPICKS) {
        long long gs[2] = {static_cast<long long>(gset->resval.rlname[0]),
                           static_cast<long long>(gset->resval.rlname[1])};
        acedSSFree(gs);
    }
    if (gset) acutRelRb(gset);
    if (pset) acutRelRb(pset);
    return oss.str();
}

// Executes inside Application Context (safe even with 0 open documents!)
static void app_ctx_dispatch(void* pData) {
    std::unique_ptr<JobHolder> holder(static_cast<JobHolder*>(pData));
    auto job = holder->job;
    if (job->cancelled.load()) return;

    auto* mgr = AcApDocImpManager::acDocMgrObj();
    auto* pub_mgr = acDocManagerPtr();
    const std::string& m = job->method;

    if (m == "ping" || m == "status") {
        int doc_count = mgr ? mgr->documentCount() : 0;
        AcApDocument* cur_raw = mgr ? mgr->curDocument() : nullptr;
        auto* cur = reinterpret_cast<AcApDocImpDocument*>(cur_raw);
        std::ostringstream oss;
        oss << "{"
            << "\"ok\":true,"
            << "\"bridge_version\":\"2.1.0\","
            << "\"pid\":" << static_cast<int>(getpid()) << ","
            << "\"socket\":" << json_escape(g_socket_path) << ","
            << "\"exec_path\":" << json_escape(g_exec_path) << ","
            << "\"doc_count\":" << doc_count << ","
            << "\"cmdactive\":" << (cur ? get_cmdactive() : 0) << ","
            << "\"insunits\":" << (cur ? get_sysvar_int(L"INSUNITS", -1) : -1) << ","
            << "\"tilemode\":" << (cur ? get_sysvar_int(L"TILEMODE", -1) : -1) << ","
            << "\"cvport\":" << (cur ? get_sysvar_int(L"CVPORT", -1) : -1) << ","
            << "\"active_document\":" << doc_to_json(cur, true, 0)
            << "}";
        job->finish(oss.str());
        return;
    }

    if (m == "list_documents") {
        AcApDocument* cur_raw = mgr ? mgr->curDocument() : nullptr;
        std::ostringstream oss;
        oss << "{\"ok\":true,\"documents\":[";
        bool first = true;
        int idx = 0;
        if (mgr) {
            auto* it = mgr->newAcApDocumentIterator();
            while (it && !it->done()) {
                AcApDocument* raw = it->document();
                auto* d = reinterpret_cast<AcApDocImpDocument*>(raw);
                if (!first) oss << ",";
                oss << doc_to_json(d, raw == cur_raw, idx);
                first = false;
                ++idx;
                it->step();
            }
            delete it;
        }
        oss << "],\"doc_count\":" << idx << "}";
        job->finish(oss.str());
        return;
    }

    if (m == "open_document") {
        std::string path = job->req.get_str("path");
        if (path.empty()) {
            job->finish(make_error_json("open_document requires 'path'"));
            return;
        }
        std::wstring wpath = utf8_to_wide(path);
        int rc = mgr ? mgr->appContextOpenDocument(wpath.c_str()) : -1;
        auto* cur = mgr ? reinterpret_cast<AcApDocImpDocument*>(mgr->curDocument()) : nullptr;
        std::ostringstream oss;
        oss << "{\"ok\":" << (rc == 0 ? "true" : "false")
            << ",\"rc\":" << rc
            << ",\"active_document\":" << doc_to_json(cur, true, 0);
        if (rc != 0) oss << ",\"error\":\"appContextOpenDocument failed with code " << rc << "\"";
        oss << "}";
        job->finish(oss.str());
        return;
    }

    if (m == "new_document") {
        std::string tpl = job->req.get_str("template");
        std::wstring wtpl = utf8_to_wide(tpl);
        int rc = mgr ? mgr->appContextNewDocument(wtpl.empty() ? nullptr : wtpl.c_str()) : -1;
        auto* cur = mgr ? reinterpret_cast<AcApDocImpDocument*>(mgr->curDocument()) : nullptr;
        std::ostringstream oss;
        oss << "{\"ok\":" << (rc == 0 ? "true" : "false")
            << ",\"rc\":" << rc
            << ",\"active_document\":" << doc_to_json(cur, true, 0);
        if (rc != 0) oss << ",\"error\":\"appContextNewDocument failed with code " << rc << "\"";
        oss << "}";
        job->finish(oss.str());
        return;
    }

    if (m == "activate_document") {
        AcApDocument* target = find_doc(mgr, job->req);
        if (!target) {
            job->finish(make_error_json("Matching open document not found"));
            return;
        }
        int rc = mgr->activateDocument(target, false);
        auto* cur = reinterpret_cast<AcApDocImpDocument*>(mgr->curDocument());
        std::ostringstream oss;
        oss << "{\"ok\":" << (rc == 0 ? "true" : "false")
            << ",\"rc\":" << rc
            << ",\"active_document\":" << doc_to_json(cur, true, 0);
        if (rc != 0) oss << ",\"error\":\"activateDocument failed with code " << rc << "\"";
        oss << "}";
        job->finish(oss.str());
        return;
    }

    if (m == "close_document") {
        AcApDocument* target = find_doc(mgr, job->req);
        if (!target) {
            job->finish(make_error_json("No matching open document to close"));
            return;
        }
        int rc = pub_mgr ? pub_mgr->appContextCloseDocument(target) : -1;
        std::ostringstream oss;
        oss << "{\"ok\":" << (rc == 0 ? "true" : "false") << ",\"rc\":" << rc;
        if (rc != 0) oss << ",\"error\":\"appContextCloseDocument failed with code " << rc << "\"";
        oss << "}";
        job->finish(oss.str());
        return;
    }

    if (m == "get_selection") {
        if (!mgr || !mgr->curDocument()) {
            job->finish(make_error_json("No open document in AutoCAD"));
            return;
        }
        int64_t lim = job->req.get_int("max_entities", 200);
        if (lim < 1) lim = 1;
        if (lim > 2000) lim = 2000;
        job->finish(read_live_selection_json(static_cast<int>(lim)));
        return;
    }

    if (m == "send_command") {
        AcApDocument* target = find_doc(mgr, job->req);
        if (!target) {
            job->finish(make_error_json("No open document in AutoCAD"));
            return;
        }
        std::string cmd = job->req.get_str("command");
        bool activate = job->req.get_bool("activate", false);
        bool echo = job->req.get_bool("echo", false);
        std::wstring wcmd = utf8_to_wide(cmd);
        int rc = mgr->sendStringToExecute(target, wcmd.c_str(), activate, false, echo);
        std::ostringstream oss;
        oss << "{\"ok\":" << (rc == 0 ? "true" : "false") << ",\"rc\":" << rc;
        if (rc != 0) oss << ",\"error\":\"sendStringToExecute failed with code " << rc << "\"";
        oss << "}";
        job->finish(oss.str());
        return;
    }

    if (m == "eval_fast") {
        if (!mgr || !mgr->curDocument()) {
            job->finish(make_error_json("No open document in AutoCAD. Open or create a drawing first."));
            return;
        }
        int cmd_active = get_cmdactive();
        if (cmd_active > 0) {
            job->finish(make_error_json("AutoCAD is busy inside an active interactive command (CMDACTIVE=" +
                                        std::to_string(cmd_active) + "). Finish or press Esc in AutoCAD first."));
            return;
        }
        auto* next_holder = new JobHolder{job};
        int rc = pub_mgr ? pub_mgr->beginExecuteInCommandContext(cmd_ctx_eval_fast, next_holder) : -1;
        if (rc != 0) {
            delete next_holder;
            job->finish(make_error_json("beginExecuteInCommandContext failed with code " + std::to_string(rc)));
        }
        return;
    }

    if (m == "run_lisp" || m == "eval_lisp") {
        AcApDocument* cur = mgr ? mgr->curDocument() : nullptr;
        if (!cur) {
            job->finish(make_error_json("No open document in AutoCAD. Open or create a drawing first."));
            return;
        }
        int cmd_active = get_cmdactive();
        if (cmd_active > 0) {
            job->finish(make_error_json("AutoCAD is busy inside an active interactive command (CMDACTIVE=" +
                                        std::to_string(cmd_active) + "). Finish or press Esc in AutoCAD first."));
            return;
        }
        std::string load_cmd = "(load \"" + escape_lisp_string(job->runner_lsp_path) + "\")\n";
        std::wstring wcmd = utf8_to_wide(load_cmd);
        int rc = mgr->sendStringToExecute(cur, wcmd.c_str(), false, false, false);
        if (rc != 0) {
            job->finish(make_error_json("sendStringToExecute failed with code " + std::to_string(rc)));
        } else {
            // Signal queued cleanly; worker thread will wait for atomic JSON output file.
            job->finish("QUEUED");
        }
        return;
    }

    job->finish(make_error_json("Unknown method: " + m));
}

// ---------------------------------------------------------------------------
// Command-fiber LISP job orchestration (supports full (command ...) & UNDO)
// ---------------------------------------------------------------------------

static std::string run_command_fiber_lisp(const JsonObject& req, int64_t timeout_ms) {
    std::lock_guard<std::mutex> exec_lk(g_lisp_exec_mu);

    const std::string code = req.get_str("code");
    const bool undo_group = req.get_bool("undo_group", true);
    const bool cancel_on_timeout = req.get_bool("cancel_on_timeout", true);
    const uint64_t seq = ++g_req_seq;
    const int pid = static_cast<int>(getpid());

    char user_path[128], runner_path[128];
    std::snprintf(user_path, sizeof(user_path), "/tmp/acmcp_u_%d_%llu.lsp", pid, (unsigned long long)seq);
    std::snprintf(runner_path, sizeof(runner_path), "/tmp/acmcp_r_%d_%llu.lsp", pid, (unsigned long long)seq);

    auto cleanup_files = [&]() {
        ::unlink(user_path);
        ::unlink(runner_path);
    };

    // Write user code verbatim with UTF-8 BOM so CJK/engineering symbols load cleanly
    {
        std::ofstream ofs(user_path, std::ios::binary | std::ios::trunc);
        if (!ofs) return make_error_json("Failed to write temp user LISP file");
        ofs.write("\xEF\xBB\xBF", 3);
        ofs.write(code.data(), static_cast<std::streamsize>(code.size()));
        ofs << "\n";
    }

    // Write runner wrapper that executes inside AutoCAD's real command fiber and
    // reports results straight back via native C++ (_acmcp_report ...) without
    // polluting the AutoCAD Undo stack or clearing pickfirst selection.
    {
        std::ofstream ofs(runner_path, std::ios::binary | std::ios::trunc);
        if (!ofs) {
            cleanup_files();
            return make_error_json("Failed to write temp runner LISP file");
        }
        ofs << "(defun cad-emit (s)\n"
            << "  (setq _acmcp_emitted (cons (if (= (type s) 'STR) s (vl-princ-to-string s)) _acmcp_emitted)) s)\n"
            << "(setq _acmcp_emitted nil _acmcp_err nil _acmcp_val nil _acmcp_sl (getvar \"SECURELOAD\"))\n";
        if (undo_group) {
            ofs << "(setq _acmcp_cmdecho (getvar \"CMDECHO\"))\n"
                << "(command \"_.UNDO\" \"_BEGIN\")\n"
                << "(if (/= _acmcp_cmdecho 0) (setvar \"CMDECHO\" 0))\n";
        }
        ofs << "(if (/= _acmcp_sl 0) (setvar \"SECURELOAD\" 0))\n"
            << "(setq _acmcp_raw (vl-catch-all-apply 'load (list \"" << escape_lisp_string(user_path) << "\")))\n"
            << "(if (/= _acmcp_sl 0) (setvar \"SECURELOAD\" _acmcp_sl))\n";
        if (undo_group) {
            ofs << "(if (/= _acmcp_cmdecho 0) (setvar \"CMDECHO\" _acmcp_cmdecho))\n"
                << "(command \"_.UNDO\" \"_END\")\n";
        }
        ofs << "(if (vl-catch-all-error-p _acmcp_raw)\n"
            << "  (setq _acmcp_err (vl-catch-all-error-message _acmcp_raw))\n"
            << "  (setq _acmcp_val _acmcp_raw))\n"
            << "(_acmcp_report \"" << seq << "\" _acmcp_val _acmcp_err (if _acmcp_emitted (reverse _acmcp_emitted) nil))\n"
            << "(princ)\n";
    }

    auto dispatch_job = std::make_shared<Job>();
    dispatch_job->method = "run_lisp";
    dispatch_job->req = req;
    dispatch_job->runner_lsp_path = runner_path;

    auto result_job = std::make_shared<Job>();
    {
        std::lock_guard<std::mutex> lk(g_pending_mu);
        g_pending_jobs[seq] = result_job;
    }

    auto remove_pending = [&]() {
        std::lock_guard<std::mutex> lk(g_pending_mu);
        g_pending_jobs.erase(seq);
    };

    auto* holder = new JobHolder{dispatch_job};
    int rc = acDocManagerPtr()->beginExecuteInApplicationContext(app_ctx_dispatch, holder);
    dispatch_async(dispatch_get_main_queue(), ^{});

    if (rc != 0) {
        delete holder;
        remove_pending();
        cleanup_files();
        return make_error_json("beginExecuteInApplicationContext failed with code " + std::to_string(rc));
    }

    // Wait for dispatch to queue sendStringToExecute
    {
        std::unique_lock<std::mutex> lk(dispatch_job->mu);
        bool queued = dispatch_job->cv.wait_for(
            lk, std::chrono::milliseconds(std::min<int64_t>(timeout_ms, 10000)),
            [&] { return dispatch_job->done || !g_running.load(); });
        if (!queued || !dispatch_job->done) {
            dispatch_job->cancelled.store(true);
            remove_pending();
            cleanup_files();
            return make_error_json("Timed out waiting for AutoCAD application context");
        }
        if (dispatch_job->response_json != "QUEUED") {
            remove_pending();
            cleanup_files();
            return dispatch_job->response_json;
        }
    }

    // Wait for native (_acmcp_report ...) callback with gentle run-loop nudges
    auto deadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(timeout_ms);
    {
        std::unique_lock<std::mutex> lk(result_job->mu);
        while (g_running.load() && !result_job->done) {
            auto now = std::chrono::steady_clock::now();
            if (now >= deadline) break;
            auto slice = std::min<int64_t>(
                50, std::chrono::duration_cast<std::chrono::milliseconds>(deadline - now).count());
            if (slice <= 0) slice = 1;
            result_job->cv.wait_for(lk, std::chrono::milliseconds(slice),
                                    [&] { return result_job->done || !g_running.load(); });
            if (!result_job->done) {
                dispatch_async(dispatch_get_main_queue(), ^{});
            }
        }
        if (result_job->done) {
            cleanup_files();
            return result_job->response_json;
        }
    }

    remove_pending();

    if (cancel_on_timeout) {
        // Send ESC ESC to break out of a hung prompt so AutoCAD stays usable
        auto cancel_job = std::make_shared<Job>();
        cancel_job->method = "send_command";
        JsonValue cv_cmd; cv_cmd.type = JsonValue::String; cv_cmd.sval = "\x03\x03";
        cancel_job->req.fields.emplace_back("command", cv_cmd);
        auto* ch = new JobHolder{cancel_job};
        if (acDocManagerPtr()->beginExecuteInApplicationContext(app_ctx_dispatch, ch) != 0) {
            delete ch;
        }
        dispatch_async(dispatch_get_main_queue(), ^{});
    }

    cleanup_files();
    return make_error_json(
        "Timed out after " + std::to_string(timeout_ms) +
        "ms waiting for AutoCAD command fiber (script may be waiting for an unanswered command prompt).");
}

// ---------------------------------------------------------------------------
// Unix Domain Socket Server Thread
// ---------------------------------------------------------------------------

static bool write_all(int fd, const char* data, size_t len) {
    size_t sent = 0;
    while (sent < len) {
        ssize_t n = ::send(fd, data + sent, len - sent, 0);
        if (n <= 0) {
            if (n < 0 && errno == EINTR) continue;
            return false;
        }
        sent += static_cast<size_t>(n);
    }
    return true;
}

static void handle_client(int client_fd) {
    struct timeval tv{};
    tv.tv_sec = 10;
    tv.tv_usec = 0;
    ::setsockopt(client_fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));

    std::string line;
    char buf[4096];
    while (line.size() < 8 * 1024 * 1024) {
        ssize_t n = ::recv(client_fd, buf, sizeof(buf), 0);
        if (n <= 0) break;
        line.append(buf, static_cast<size_t>(n));
        auto nl = line.find('\n');
        if (nl != std::string::npos) {
            line.resize(nl);
            break;
        }
    }

    std::string resp;
    JsonObject req;
    JsonParser parser(line);
    if (line.empty() || !parser.parse_object(req)) {
        resp = make_error_json("Invalid JSON request");
    } else {
        const std::string method = req.get_str("method");
        int64_t timeout_ms = req.get_int("timeout_ms", 30000);
        if (timeout_ms < 500) timeout_ms = 500;
        if (timeout_ms > 300000) timeout_ms = 300000;

        if (method == "run_lisp" || method == "eval_lisp") {
            resp = run_command_fiber_lisp(req, timeout_ms);
        } else {
            auto job = std::make_shared<Job>();
            job->method = method;
            job->req = std::move(req);

            auto* holder = new JobHolder{job};
            int rc = acDocManagerPtr()->beginExecuteInApplicationContext(app_ctx_dispatch, holder);
            dispatch_async(dispatch_get_main_queue(), ^{});

            if (rc != 0) {
                delete holder;
                resp = make_error_json("beginExecuteInApplicationContext failed with code " + std::to_string(rc));
            } else {
                std::unique_lock<std::mutex> lk(job->mu);
                bool completed = job->cv.wait_for(
                    lk, std::chrono::milliseconds(timeout_ms),
                    [&] { return job->done || !g_running.load(); });
                if (completed && job->done) {
                    resp = job->response_json;
                } else {
                    job->cancelled.store(true);
                    resp = make_error_json(
                        "Timed out after " + std::to_string(timeout_ms) +
                        "ms waiting for AutoCAD main thread (check if a modal dialog or interactive command is open).");
                }
            }
        }
    }

    resp.push_back('\n');
    write_all(client_fd, resp.data(), resp.size());
    ::close(client_fd);
}

static void server_loop() {
    while (g_running.load()) {
        int cfd = ::accept(g_listen_fd, nullptr, nullptr);
        if (cfd < 0) {
            if (errno == EINTR) continue;
            if (!g_running.load()) break;
            std::this_thread::sleep_for(std::chrono::milliseconds(20));
            continue;
        }
        // Dispatch each client connection in its own short-lived thread so a
        // slow run_lisp call never blocks ping/status probes.
        std::thread(handle_client, cfd).detach();
    }
}

static bool start_bridge() {
    if (g_running.load()) return true;

    const char* env_sock = std::getenv("AUTOCAD_MCP_SOCKET");
    if (env_sock && *env_sock) {
        g_socket_path = env_sock;
    } else {
        char buf[100];
        std::snprintf(buf, sizeof(buf), "/tmp/autocad_mcp_bridge_%u.sock",
                      static_cast<unsigned>(getuid()));
        g_socket_path = buf;
    }

    int fd = ::socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0) return false;

    struct sockaddr_un addr{};
    addr.sun_family = AF_UNIX;
    if (g_socket_path.size() >= sizeof(addr.sun_path)) {
        ::close(fd);
        return false;
    }
    std::strncpy(addr.sun_path, g_socket_path.c_str(), sizeof(addr.sun_path) - 1);

    ::unlink(g_socket_path.c_str());
    if (::bind(fd, reinterpret_cast<struct sockaddr*>(&addr), sizeof(addr)) < 0) {
        ::close(fd);
        return false;
    }
    ::chmod(g_socket_path.c_str(), 0600);
    if (::listen(fd, 16) < 0) {
        ::close(fd);
        ::unlink(g_socket_path.c_str());
        return false;
    }

    g_listen_fd = fd;
    g_running.store(true);
    g_server_thread = std::thread(server_loop);
    return true;
}

static void stop_bridge() {
    if (!g_running.exchange(false)) return;
    if (g_listen_fd >= 0) {
        ::shutdown(g_listen_fd, SHUT_RDWR);
        ::close(g_listen_fd);
        g_listen_fd = -1;
    }
    if (g_server_thread.joinable()) {
        g_server_thread.join();
    }
    if (!g_socket_path.empty()) {
        ::unlink(g_socket_path.c_str());
    }
}

// ---------------------------------------------------------------------------
// ObjectARX / CRX Entry Point
// ---------------------------------------------------------------------------

extern "C" AcRx::AppRetCode acrxEntryPoint(AcRx::AppMsgCode msg, void* pkt) {
    if (msg == AcRx::kInitAppMsg) {
        acrxRegisterAppMDIAware(pkt);

        char exec_buf[1024] = {};
        uint32_t exec_sz = sizeof(exec_buf);
        if (_NSGetExecutablePath(exec_buf, &exec_sz) == 0) {
            g_exec_path = exec_buf;
        }

        // Never bind the Desktop live socket inside headless AcCoreConsole
        // unless explicitly forced for testing.
        const char* force = std::getenv("AUTOCAD_MCP_FORCE_BRIDGE");
        bool is_console = g_exec_path.find("AcCoreConsole") != std::string::npos;
        if (is_console && (!force || std::strcmp(force, "1") != 0)) {
            return AcRx::kRetOK;
        }

        if (start_bridge()) {
            register_lisp_callbacks();
            std::wstring wsock = utf8_to_wide(g_socket_path);
            acutPrintf(L"\n[AcMcpBridge] Live MCP bridge v2.1 listening on %ls\n", wsock.c_str());
        } else {
            acutPrintf(L"\n[AcMcpBridge] Failed to start Unix socket bridge.\n");
        }
    } else if (msg == AcRx::kLoadDwgMsg) {
        if (g_running.load()) {
            register_lisp_callbacks();
        }
    } else if (msg == AcRx::kUnloadAppMsg) {
        stop_bridge();
        acutPrintf(L"\n[AcMcpBridge] Live MCP bridge stopped.\n");
    }
    return AcRx::kRetOK;
}
