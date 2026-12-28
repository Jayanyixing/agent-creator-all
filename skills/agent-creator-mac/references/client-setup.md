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

更新仓库后，先在根目录用 `./install.sh --dry-run` 查看改动，再运行 `./install.sh`。可重复传入 `--client` 来限定同步范围。旧技能 `cad-creator-mac` 会先备份再迁移；已安装的 `mcp/photoshop/node_modules` 与 `mcp/autocad/.venv` 保留，旧目录只保留 Photoshop MCP 兼容路径，不注册同名旧技能。如果新旧技能同时存在，安装器停止，不覆盖。

## MCP 注册

各 MCP 的安装步骤见对应指南：[cad-dxf](headless-dxf.md#首次配置-mcp-与桌面桥接)、[sketchup](sketchup-mcp.md#配置与连接)、[blender](blender-mcp.md)、[photoshop](photoshop-mcp.md#首次配置)。注册名固定为 `cad-dxf`、`sketchup`、`blender`、`photoshop`，命令中的可执行文件和脚本都写绝对路径。可选的 [Blender Lab](blender-mcp.md#可选-blender-lab) 单独注册为 `blender_lab`。`cad-dxf` 可直接指向已安装技能目录下的 `$skill_dir/mcp/autocad`（或独立的 `~/.local/share/autocad-mcp`）。下面先把路径存进变量，再按客户端注册。

```sh
dxf_python="$skill_dir/mcp/autocad/.venv/bin/python"
dxf_server="$skill_dir/mcp/autocad/server.py"
su_bin="$HOME/.local/bin/sketchup-mcp-rs"
su_upstream="$HOME/.local/share/sketchup-mcp/server/index.mjs"
uvx_bin="$(command -v uvx)"
```

`sketchup` 使用原生 Rust 双引擎二进制 `~/.local/bin/sketchup-mcp-rs`（由 `bash "$skill_dir/mcp/sketchup/build_and_install.sh"` 编译安装）：无头工具 `skp_headless_*` 直接 `dlopen` 本机 `SketchUpAPI.framework` 零延迟运行；桌面实时工具懒加载代理上游 `2ez4gcx/sketchup-mcp`（默认 `~/.local/share/sketchup-mcp/server/index.mjs`，可通过 `SKETCHUP_MCP_UPSTREAM` 覆盖；设 `SKETCHUP_MCP_ENHANCED=0` 回退上游原版）。

**Codex**

```sh
codex mcp add cad-dxf -- "$dxf_python" "$dxf_server"
codex mcp add sketchup --env SKETCHUP_MCP_TIMEOUT=600 --env SKETCHUP_MCP_UPSTREAM="$su_upstream" -- "$su_bin"
codex mcp add blender --env BLENDER_PORT=9877 -- "$uvx_bin" mcp-for-blender@2.5.2 --port 9877
```

大模型导出和渲染较慢，在 `~/.codex/config.toml` 的 `[mcp_servers.sketchup]` 与 `[mcp_servers.blender]` 下加 `tool_timeout_sec = 600`。

**Claude Code**

```sh
claude mcp add --scope user --transport stdio cad-dxf -- "$dxf_python" "$dxf_server"
claude mcp add --scope user --env SKETCHUP_MCP_TIMEOUT=600 --env SKETCHUP_MCP_UPSTREAM="$su_upstream" --transport stdio sketchup -- "$su_bin"
claude mcp add --scope user --env BLENDER_PORT=9877 --transport stdio blender -- "$uvx_bin" mcp-for-blender@2.5.2 --port 9877
```

长时间渲染前，可在启动 Claude Code 的环境里设 `MCP_TOOL_TIMEOUT=600000`（毫秒）。

**Gemini CLI 与 Antigravity**：把下列条目合并到 Gemini CLI 的 `~/.gemini/settings.json` 或 Antigravity 的 `~/.gemini/config/mcp_config.json` 中已有的 `mcpServers`，并替换为实际绝对路径。

```json
"cad-dxf": {"command": "/abs/autocad-mcp/.venv/bin/python", "args": ["/abs/autocad-mcp/server.py"]},
"sketchup": {"command": "/Users/<user>/.local/bin/sketchup-mcp-rs", "args": [],
             "env": {"SKETCHUP_MCP_TIMEOUT": "600", "SKETCHUP_MCP_UPSTREAM": "/Users/<user>/.local/share/sketchup-mcp/server/index.mjs"}},
"blender": {"command": "/abs/uvx", "args": ["mcp-for-blender@2.5.2", "--port", "9877"],
            "env": {"BLENDER_PORT": "9877"}}
```

Photoshop 使用已安装技能的 `$skill_dir/mcp/photoshop/visual.mjs`。已有 `photoshop` 配置只需替换原启动脚本参数，保留该客户端的 Node、环境变量和其他 MCP 注册。见[画布反馈配置](photoshop-mcp.md#首次配置)。

**Hermes**：沿用 [Photoshop 示例](photoshop-mcp.md#首次配置)的格式，即 `hermes mcp add <名称> --command <绝对路径> --env KEY=VALUE --args <参数>`。

```sh
hermes mcp add cad-dxf --command "$dxf_python" --args "$dxf_server"
hermes mcp add sketchup --command "$su_bin" --env SKETCHUP_MCP_TIMEOUT=600 --env SKETCHUP_MCP_UPSTREAM="$su_upstream"
```

Blender 的参数里有 `--port`。若 Hermes 把它当作自己的选项而报错，就在 Hermes 的 MCP 配置中把参数写成 `mcp-for-blender@2.5.2`、`--port`、`9877` 三项。

注册后重新加载 MCP 或开启新会话，确认工具已出现：`drawing_summary`、`autocad_status`、`autocad_live_status`、`skp_headless_info`、`skp_headless_export_obj`、`ping`、`capture_views`、`get_hierarchy`、`get_scene_info`、`photoshop_ping`、`photoshop_inspect_canvas`。

## 已验证范围

`cad-dxf` 内置三引擎（ezdxf 文件/预览、macOS 无界面 `AcCoreConsole` 双向校验转存、AutoCAD 2027 原生 CRX 实时桌面桥接 `AcMcpBridge.bundle` 共 13 工具）已在 macOS Apple Silicon + AutoCAD 2027 + Antigravity 实机全链路验证通过。`sketchup`（原生 Rust 双引擎 `sketchup-mcp-rs v2.0.0`：`SketchUpAPI.framework` 无头 8 工具 + 上游 v1.10.0 与 12 增强桌面工具共 60 工具）已在 macOS Apple Silicon + SketchUp 2026（26.0.428）+ Antigravity / Codex 实机验证通过。`photoshop` 已在 Codex 中实测。Blender MCP 已在 Codex、Claude Code 和 Antigravity 中配置，并实测过 `get_scene_info`、`execute_blender_code` 与无头 OBJ + `_sun.json` 联动导入。新版桌面插件已在 Codex 核对协议与场景，Blender Lab 已独立验证 stdio 和后台场景。其余组合按各客户端的注册格式编写，尚未逐一实测；首次使用时先调用一次只读工具确认连接。
