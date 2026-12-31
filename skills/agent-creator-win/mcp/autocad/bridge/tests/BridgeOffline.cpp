// macOS offline test. Compile this translation unit alone, without AutoCAD
// libraries or the installer: clang++ -std=c++17 tests/BridgeOffline.cpp -o /tmp/bridge-test
#include <cassert>
#include "../AcMcpBridge.cpp"

// Minimal host stubs. Calls execute synchronously in the test.
static AcApDocImpDocument a, b;
static AcApDocument* active = reinterpret_cast<AcApDocument*>(&a);
static int commands = 0;
static int secureLoad = 2;
static int busy = 0;
static resbuf* arguments = nullptr;
static bool answer = false;

AcApDocManager* acDocManagerPtr() { static AcApDocManager manager; return &manager; }
AcApDocImpManager* AcApDocImpManager::acDocMgrObj() {
    static AcApDocImpManager manager;
    return &manager;
}
AcApDocument* AcApDocImpManager::curDocument() const { return active; }
const wchar_t* AcApDocImpDocument::fileName() const { return this == &a ? L"A.dwg" : L"B.dwg"; }
const wchar_t* AcApDocImpDocument::docTitle() const { return fileName(); }
bool AcApDocImpDocument::isReadOnly() const { return false; }
int AcApDocImpManager::documentCount() const { return 2; }
AcApImpDocumentIterator* AcApDocImpManager::newAcApDocumentIterator() { return nullptr; }
bool AcApImpDocumentIterator::done() const { return true; }
AcApDocument* AcApImpDocumentIterator::document() { return nullptr; }
void AcApImpDocumentIterator::step() {}
int AcApDocImpManager::sendStringToExecute(AcApDocument* doc, const wchar_t*, bool, bool, bool) {
    assert(doc == active);
    ++commands;
    return 0;
}
int AcApDocImpManager::activateDocument(AcApDocument*, bool) { return -1; }
int AcApDocImpManager::appContextNewDocument(const wchar_t*) { return -1; }
int AcApDocImpManager::appContextOpenDocument(const wchar_t*) { return -1; }
int AcApDocManager::appContextCloseDocument(AcApDocument*) { return -1; }
int AcApDocManager::beginExecuteInApplicationContext(void (*fn)(void*), void* job) { fn(job); return 0; }
int AcApDocManager::beginExecuteInCommandContext(void (*fn)(void*), void* job) { fn(job); return 0; }
int acutPrintf(const wchar_t*, ...) { return 0; }
void acrxRegisterAppMDIAware(void*) {}
int acutRelRb(resbuf*) { return 0; }
int acedGetVar(const wchar_t* name, resbuf* value) {
    value->restype = kRTSHORT;
    value->resval.rint = !std::wcscmp(name, L"SECURELOAD") ? secureLoad : busy;
    return kRTNORM;
}
int acedSetVar(const wchar_t* name, const resbuf* value) {
    assert(!std::wcscmp(name, L"SECURELOAD"));
    secureLoad = value->resval.rint;
    return kRTNORM;
}
int acedEvaluateLisp(const wchar_t* expr, resbuf*&) {
    if (std::wcsstr(expr, L"SECURELOAD")) secureLoad = 0;
    return -1; // Simulate interpreter failure before cleanup
}
int acedSSGetFirst(resbuf**, resbuf**) { return -1; }
int acedSSLength(const long long*, int*) { return -1; }
int acedSSName(const long long*, int, long long*) { return -1; }
int acedSSFree(const long long*) { return -1; }
resbuf* acdbEntGet(const long long*) { return nullptr; }
int acedDefun(const wchar_t*, int) { return 0; }
int acedRegFunc(int (*)(), int) { return 0; }
resbuf* acedGetArgs() { return arguments; }
int acedRetT() { answer = true; return 0; }
int acedRetNil() { answer = false; return 0; }

static void test_private_files_and_runner() {
    std::string name;
    {
        TempLisp file, other;
        assert(file.write("hello") && other.write("second"));
        name = file.path();
        struct stat st{};
        assert(name != other.path() && ::lstat(name.c_str(), &st) == 0);
        assert(S_ISREG(st.st_mode) && (st.st_mode & 077) == 0);
        for (bool undo : {false, true}) {
            const auto script = runner_source(name, 42, undo);
            int depth = 0;
            for (char ch : script) {
                if (ch == '(') ++depth;
                if (ch == ')') --depth;
                assert(depth >= 0);
            }
            assert(depth == 0);
            assert(script.find("(defun *error*") != std::string::npos);
            assert(script.find("(if (_acmcp_begin \"42\")") != std::string::npos);
            assert(script.find("_acmcp_restore 'setvar") < script.find("_acmcp_report"));
            assert((script.find("\"_BEGIN\"") != std::string::npos) == undo);
            assert(script.find("_acmcp_restore 'command-s") != std::string::npos);
        }
    }
    assert(::access(name.c_str(), F_OK) != 0);
}

static void test_document_guard() {
    auto job = std::make_shared<Job>();
    job->capture_target(active);
    cmd_ctx_eval_fast(new JobHolder{job});
    assert(secureLoad == 2 && job->response_json.find("\"ok\":false") != std::string::npos);
    job->method = "cancel_runner";
    job->sequence = 42;
    resbuf arg{};
    wchar_t seq[] = L"42";
    arg.restype = kRTSTR;
    arg.resval.rstring = seq;
    arguments = &arg;
    g_pending_jobs[42] = job;
    AcApDocument* original = active;
    active = reinterpret_cast<AcApDocument*>(&b);
    acmcp_begin_callback();
    assert(!answer && g_active_runner.load() == 0);
    active = original;
    acmcp_begin_callback();
    assert(answer && g_active_runner.load() == 42);
    busy = 1;
    active = reinterpret_cast<AcApDocument*>(&b);
    app_ctx_dispatch(new JobHolder{job});
    assert(commands == 0);
    active = original;
    app_ctx_dispatch(new JobHolder{job});
    assert(commands == 1);
    acmcp_report_callback();
    app_ctx_dispatch(new JobHolder{job});
    assert(commands == 1 && !g_active_runner.load());
    JobHolder pending{job};
    assert(acrxEntryPoint(AcRx::kUnloadAppMsg, nullptr) == AcRx::kRetError);
    busy = 0;
    arguments = nullptr;
}

static void test_disconnect_and_shutdown() {
    int pair[2];
    assert(::socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0);
    assert(::shutdown(pair[0], SHUT_WR) == 0);
    handle_client(pair[1]);
    timeval value{};
    socklen_t n = sizeof(value);
    assert(::getsockopt(pair[1], SOL_SOCKET, SO_SNDTIMEO, &value, &n) == 0 && value.tv_sec > 0);
    ::close(pair[0]);
    assert(!write_all(pair[1], "x", 1)); // Broken pipe must not terminate the process
    ::close(pair[1]);
    assert(::socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0);
    auto start = std::chrono::steady_clock::now();
    { Client worker(pair[1]); } // join even with a silent peer
    ::close(pair[0]);
    assert(std::chrono::steady_clock::now() - start < std::chrono::seconds(2));
}

static void test_timeout_bounds() {
    auto timeout = [](const std::string& raw) {
        JsonObject req;
        const auto payload = "{\"timeout_ms\":" + raw + "}";
        return JsonParser(payload).parse_object(req) ? request_timeout_ms(req) : int64_t(-1);
    };
    assert(request_timeout_ms(JsonObject{}) == 30000);
    assert(timeout("1") == 500 && timeout("500") == 500);
    assert(timeout("600000") == 600000 && timeout("3600000") == 3600000);
    for (auto raw : {"0", "-1", "1.5", "3600001", "1e20", "1e500", "18446744073709551615"}) {
        assert(timeout(raw) == -1);
    }
}

int main() {
    test_timeout_bounds();
    g_running.store(true);
    test_private_files_and_runner();
    test_document_guard();
    test_disconnect_and_shutdown();
    assert(g_host_callbacks.load() == 0);
    g_running.store(false);
    std::puts("Offline bridge checks passed.");
}
