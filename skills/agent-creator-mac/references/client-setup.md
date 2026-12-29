# 客户端目录与 MCP 注册

## 技能目录

`<skill_dir>` 指本技能 `SKILL.md` 所在目录的绝对路径。以本次加载的 `SKILL.md` 实际路径为准；未知时按客户端查下表。命令行示例写作 `"$skill_dir"`，运行前先设置变量，例如 `skill_dir="$HOME/.claude/skills/agent-creator-mac"`。内置 Blender 子技能里的 `<skills_dir>` 是 `<skill_dir>/blender-skills`。

| 客户端 | 用户级技能目录 |
| :--- | :--- |
| Codex | `~/.codex/skills/agent-creator-mac`（可用 `CODEX_HOME` 覆盖） |
| Claude Code | `~/.claude/skills/agent-creator-mac` |
| Google Antigravity | `~/.gemini/config/skills/agent-creator-mac` |
| Gemini CLI | `~/.gemini/skills/agent-creator-mac` |
| Hermes | `$HERMES_HOME/skills/agent-creator-mac`（未设置时为 `~/.hermes/skills/agent-creator-mac`） |

更新仓库后，先在根目录用 `./install.sh --dry-run` 查看改动，再运行 `./install.sh`。可重复传入 `--client` 来限定同步范围。旧技能 `cad-creator-mac` 会先备份再迁移；已安装的 `mcp/photoshop/node_modules`、`mcp/autocad/.venv` 与 4 个 Rust crate 的 `target/`/`dist/` 编译产物保留；若任一 Rust crate 源码变动或缺少 `~/.local/bin/` 二进制，安装器会自动提示运行 `rust/build_all.sh` 或对应 `build_and_install.sh`。

## MCP 注册

各 MCP 的安装步骤见对应指南：[cad-dxf](headless-dxf.md#首次配置-mcp-与桌面桥接)、[sketchup](sketchup-mcp.md#1-首次编译与配置)、[blender](blender-mcp.md)、[photoshop](photoshop-mcp.md#首次配置)。首次安装请先一次性编译全部 4 个原生 ARM64 Rust 引擎到 `~/.local/bin/`：

```sh
bash "$skill_dir/rust/build_all.sh"
```

注册名固定为 `cad-dxf`、`sketchup`、`blender`、`photoshop`，命令中的可执行文件和脚本都写绝对路径。可选的 [Blender Lab](blender-mcp.md#可选-blender-lab) 单独注册为 `blender_lab`。下面先把路径存进变量，再按客户端注册：

```sh
cad_bin="$HOME/.local/bin/cad-dxf-rs"
cad_py="$skill_dir/mcp/autocad/.venv/bin/python"
cad_drawings="$skill_dir/mcp/autocad/drawings.py"
su_bin="$HOME/.local/bin/sketchup-mcp-rs"
su_upstream="$HOME/.local/share/sketchup-mcp/server/index.mjs"
ps_bin="$HOME/.local/bin/photoshop-mcp-rs"
ps_upstream="$skill_dir/mcp/photoshop/node_modules/@alisaitteke/photoshop-mcp/dist/index.js"
ac_tools="$HOME/.local/bin/ac-tools"
uvx_bin="$(command -v uvx)"
```

- `cad-dxf`：使用原生 Rust `~/.local/bin/cad-dxf-rs`（纯 Rust DXF 解析与白纸 PNG/SVG 渲染 + `AcCoreConsole` + Unix Socket 桌面桥；仅 `drawing_run` 懒加载 `CAD_DRAWING_PYTHON` + `CAD_DRAWINGS_PY`）。
- `sketchup`：使用原生 Rust `~/.local/bin/sketchup-mcp-rs`（无头工具直接 `dlopen` 本机 `SketchUpAPI.framework`；桌面实时工具懒加载代理 `SKETCHUP_MCP_UPSTREAM`，设 `SKETCHUP_MCP_ENHANCED=0` 回退上游原版）。
- `photoshop`：使用原生 Rust `~/.local/bin/photoshop-mcp-rs`（62x 冷启动提速，内置零 Photoshop 离线工具 `photoshop_audit_psd` 调 `AC_TOOLS_BIN`，并懒加载代理 `PHOTOSHOP_MCP_UPSTREAM`；设 `PSMCP_VISUAL=0` 回退上游原版）。

**Codex**

```sh
codex mcp add cad-dxf --env CAD_DRAWING_PYTHON="$cad_py" --env CAD_DRAWINGS_PY="$cad_drawings" -- "$cad_bin"
codex mcp add sketchup --env SKETCHUP_MCP_TIMEOUT=600 --env SKETCHUP_MCP_UPSTREAM="$su_upstream" -- "$su_bin"
codex mcp add photoshop --env ANALYTICS_DISABLED=1 --env PSMCP_FEEDBACK=0 --env PSMCP_UPDATE_CHECK=0 \
  --env PHOTOSHOP_MCP_UPSTREAM="$ps_upstream" --env AC_TOOLS_BIN="$ac_tools" -- "$ps_bin"
codex mcp add blender --env BLENDER_PORT=9877 -- "$uvx_bin" mcp-for-blender@2.5.2 --port 9877
```

大模型导出和渲染较慢，在 `~/.codex/config.toml` 的 `[mcp_servers.sketchup]` 与 `[mcp_servers.blender]` 下加 `tool_timeout_sec = 600`。

**Claude Code**

```sh
claude mcp add --scope user --transport stdio --env CAD_DRAWING_PYTHON="$cad_py" --env CAD_DRAWINGS_PY="$cad_drawings" cad-dxf -- "$cad_bin"
claude mcp add --scope user --env SKETCHUP_MCP_TIMEOUT=600 --env SKETCHUP_MCP_UPSTREAM="$su_upstream" --transport stdio sketchup -- "$su_bin"
claude mcp add --scope user --transport stdio --env ANALYTICS_DISABLED=1 --env PSMCP_FEEDBACK=0 --env PSMCP_UPDATE_CHECK=0 \
  --env PHOTOSHOP_MCP_UPSTREAM="$ps_upstream" --env AC_TOOLS_BIN="$ac_tools" photoshop -- "$ps_bin"
claude mcp add --scope user --env BLENDER_PORT=9877 --transport stdio blender -- "$uvx_bin" mcp-for-blender@2.5.2 --port 9877
```

长时间渲染前，可在启动 Claude Code 的环境里设 `MCP_TOOL_TIMEOUT=600000`（毫秒）。

**Gemini CLI 与 Antigravity**：把下列条目合并到 Gemini CLI 的 `~/.gemini/settings.json` 或 Antigravity 的 `~/.gemini/config/mcp_config.json` 中已有的 `mcpServers`，并替换为实际绝对路径。

```json
"cad-dxf": {"command": "/Users/<user>/.local/bin/cad-dxf-rs", "args": [],
            "env": {"CAD_DRAWING_PYTHON": "/Users/<user>/.gemini/config/skills/agent-creator-mac/mcp/autocad/.venv/bin/python",
                    "CAD_DRAWINGS_PY": "/Users/<user>/.gemini/config/skills/agent-creator-mac/mcp/autocad/drawings.py"}},
"sketchup": {"command": "/Users/<user>/.local/bin/sketchup-mcp-rs", "args": [],
             "env": {"SKETCHUP_MCP_TIMEOUT": "600", "SKETCHUP_MCP_UPSTREAM": "/Users/<user>/.local/share/sketchup-mcp/server/index.mjs"}},
"photoshop": {"command": "/Users/<user>/.local/bin/photoshop-mcp-rs", "args": [],
              "env": {"ANALYTICS_DISABLED": "1", "PSMCP_FEEDBACK": "0", "PSMCP_UPDATE_CHECK": "0",
                      "PHOTOSHOP_MCP_UPSTREAM": "/Users/<user>/.gemini/config/skills/agent-creator-mac/mcp/photoshop/node_modules/@alisaitteke/photoshop-mcp/dist/index.js",
                      "AC_TOOLS_BIN": "/Users/<user>/.local/bin/ac-tools"}},
"blender": {"command": "/abs/uvx", "args": ["mcp-for-blender@2.5.2", "--port", "9877"],
            "env": {"BLENDER_PORT": "9877"}}
```

**Hermes**：沿用 `hermes mcp add <名称> --command <绝对路径> --env KEY=VALUE` 格式：

```sh
hermes mcp add cad-dxf --command "$cad_bin" --env CAD_DRAWING_PYTHON="$cad_py" --env CAD_DRAWINGS_PY="$cad_drawings"
hermes mcp add sketchup --command "$su_bin" --env SKETCHUP_MCP_TIMEOUT=600 --env SKETCHUP_MCP_UPSTREAM="$su_upstream"
hermes mcp add photoshop --command "$ps_bin" --env ANALYTICS_DISABLED=1 --env PSMCP_FEEDBACK=0 --env PSMCP_UPDATE_CHECK=0 \
  --env PHOTOSHOP_MCP_UPSTREAM="$ps_upstream" --env AC_TOOLS_BIN="$ac_tools"
```

Blender 的参数里有 `--port`。若 Hermes 把它当作自己的选项而报错，就在 Hermes 的 MCP 配置中把参数写成 `mcp-for-blender@2.5.2`、`--port`、`9877` 三项。

注册后重新加载 MCP 或开启新会话，确认工具已出现：`drawing_summary`、`autocad_status`、`autocad_live_status`、`skp_headless_info`、`skp_headless_export_obj`、`ping`、`capture_views`、`get_hierarchy`、`get_scene_info`、`photoshop_ping`、`photoshop_inspect_canvas`、`photoshop_audit_psd`。

### 版本与按需启动

CLI 包装脚本依次选择显式指定的程序、用户共享安装和技能内的 `dist`。需要验证某一份构建时，用 `AC_TOOLS_BIN` 或 `SKETCHUP_MCP_RS_BIN` 指定绝对路径。CAD Worker 可使用与 `drawings.py` 同目录的 `.venv/bin/python`，已配置的共享虚拟环境也可继续使用。

使用按需启动器的环境升级后，要从新进程同时核对版本、工具、提示词和资源。Photoshop 离线审计及只读状态不需要常驻，正在编辑的会话应保留。未安装按需启动器时直接注册程序即可。

## 已验证范围

4 个原生 ARM64 Rust 引擎（`sketchup-mcp-rs v2.0.0`、`cad-dxf-rs v1.0.0`、`photoshop-mcp-rs v1.0.0`、`ac-tools v1.0.0`）已在 macOS Apple Silicon + AutoCAD 2027 + SketchUp 2026（26.0.428）+ Blender 5.3.0 + Antigravity / Codex 全链路实测通过（含 `McpIdle` 按需冷启动目录）。宿主内嵌运行时（Blender `bpy`、AutoCAD `AcMcpBridge.bundle` CRX 插件、PPTX `python-pptx` 及 `drawing_run` 懒加载 `ezdxf` Worker）均保持原生宿主运行。其余客户端按各自标准配置格式编写，首次使用时先调用一次只读工具确认连接。
