# Windows 客户端目录、构建安装与 MCP 注册

`agent-creator-win` 是 [`Jayanyixing/agent-creator-all`](https://github.com/Jayanyixing/agent-creator-all) 的 Windows x64 原生技能套件（MIT License），面向 Windows 10/11 + PowerShell 5.1+，同时在底层 Rust 与脚本中保留对 macOS/Unix 的跨平台兼容。

## 技能目录

`<skill_dir>` 指本技能 `SKILL.md` 所在目录的绝对路径。以本次加载的 `SKILL.md` 实际路径为准；未知时按客户端查下表。PowerShell 示例写作 `$skillDir`，运行前先设置变量，例如 `$skillDir = "$env:USERPROFILE\.gemini\config\skills\agent-creator-win"`。内置 Blender 子技能里的 `<skills_dir>` 是 `<skill_dir>\blender-skills`。

| 客户端 | Windows 用户级技能目录 |
| :--- | :--- |
| Google Antigravity | `%USERPROFILE%\.gemini\config\skills\agent-creator-win` |
| Codex | `%CODEX_HOME%\skills\agent-creator-win`（默认 `%USERPROFILE%\.codex\skills\agent-creator-win`） |
| Claude Code | `%USERPROFILE%\.claude\skills\agent-creator-win` |
| Gemini CLI | `%USERPROFILE%\.gemini\skills\agent-creator-win` |
| Hermes | `%HERMES_HOME%\skills\agent-creator-win`（默认 `%USERPROFILE%\.hermes\skills\agent-creator-win`） |

### 安装与同步（`install.ps1`）

仓库根目录提供 PowerShell 5.1 兼容的多客户端安装/更新脚本 `install.ps1`：

```powershell
# 先预览目标路径、改动清单、保留目录与 Rust 二进制状态（不修改磁盘）
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -DryRun -Client antigravity

# 安装或更新指定客户端（支持 antigravity / codex / claude / gemini / hermes / all）
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Client antigravity
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Client antigravity,codex
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Client all -SkipBuild
```

- **自动备份**：覆盖已有安装前，自动将受追踪文件备份至 `%LOCALAPPDATA%\agent-creator-win\backups\<yyyyMMdd-HHmmss>\<client>\`（可用 `-BackupDir` 自定义根目录）。
- **依赖与产物保留**：同步时自动保留目标目录中的 `.venv`、`node_modules`、`dist`、`target`。
- **二进制新鲜度检查**：自动核对 `%USERPROFILE%\.local\bin\` 与各 crate `dist\` 下的 4 个原生 `.exe` 是否缺失或落后于源码；非 `-DryRun` 且未传 `-SkipBuild` 时会自动调用 `build_all.ps1` 重建。

## 编译全部 4 个原生 Windows Rust 引擎（`build_all.ps1`）

首次安装或源码更新后，在仓库根目录运行 `build_all.ps1`（需要 Windows Rust 工具链 `cargo`/`rustc` 与 MSVC Build Tools）：

```powershell
# 跑工作区测试 + release 编译，并安装全部 4 个 .exe 至 %USERPROFILE%\.local\bin\ 及各 crate dist\
powershell -NoProfile -ExecutionPolicy Bypass -File .\build_all.ps1

# 跳过单测或仅重建部分 crate
powershell -NoProfile -ExecutionPolicy Bypass -File .\build_all.ps1 -SkipTests
powershell -NoProfile -ExecutionPolicy Bypass -File .\build_all.ps1 -SkipTests -Crates ac-tools,sketchup-mcp-rs
```

编译产物同时安装到 `%USERPROFILE%\.local\bin\` 与各 crate 的 `dist\`，并输出每个 `.exe` 的 `--version` 与 SHA-256：

- `%USERPROFILE%\.local\bin\ac-tools.exe`（`skills\agent-creator-win\rust\ac-tools\dist\ac-tools.exe`）
- `%USERPROFILE%\.local\bin\cad-dxf-rs.exe`（`skills\agent-creator-win\rust\cad-dxf-rs\dist\cad-dxf-rs.exe`）
- `%USERPROFILE%\.local\bin\photoshop-mcp-rs.exe`（`skills\agent-creator-win\rust\photoshop-mcp-rs\dist\photoshop-mcp-rs.exe`）
- `%USERPROFILE%\.local\bin\sketchup-mcp-rs.exe`（`skills\agent-creator-win\mcp\sketchup\dist\sketchup-mcp-rs.exe`）

## MCP 注册

各 MCP 的详细功能见对应指南：[cad-dxf](headless-dxf.md#首次配置-mcp-与桌面桥接)、[sketchup](sketchup-mcp.md#1-首次编译与配置)、[blender](blender-mcp.md)、[photoshop](photoshop-mcp.md#首次配置)。

注册名固定为 `cad-dxf`、`sketchup`、`blender`、`photoshop`，命令中的可执行文件和脚本均填写 Windows 绝对路径。可选的 [Blender Lab](blender-mcp.md#可选-blender-lab) 单独注册为 `blender_lab`。先在 PowerShell 里把路径存进变量：

```powershell
$skillDir    = "$env:USERPROFILE\.gemini\config\skills\agent-creator-win"
$localBin    = "$env:USERPROFILE\.local\bin"
$cadBin      = "$localBin\cad-dxf-rs.exe"
$cadPy       = "$skillDir\mcp\autocad\.venv\Scripts\python.exe"
$cadDrawings = "$skillDir\mcp\autocad\drawings.py"
$suBin       = "$localBin\sketchup-mcp-rs.exe"
$psBin       = "$localBin\photoshop-mcp-rs.exe"
$psUpstream  = "$skillDir\mcp\photoshop\win_ps_com_mcp.py"
$acTools     = "$localBin\ac-tools.exe"
$uvxBin      = (Get-Command uvx -ErrorAction SilentlyContinue).Source
```

### 各引擎 Windows 关键环境变量与端口约定

- **`cad-dxf`（`cad-dxf-rs.exe`）**：
  - 纯 Rust DXF 解析与白纸 PNG/SVG 渲染；仅 `drawing_run` 懒加载 `CAD_DRAWING_PYTHON` + `CAD_DRAWINGS_PY`（Python `.venv\Scripts\python.exe` + `ezdxf`）。
  - 无界面 DWG/DXF 互转与 AutoLISP 自动发现本机 AutoCAD 的 `accoreconsole.exe`（可用 `AUTOCAD_ACCORECONSOLE` / `ACCORECONSOLE_BIN` 显式指定）。
  - 实时桌面桥在 Windows 上通过 AutoCAD COM（`mcp\autocad\win_com_bridge.py`，连接 `AutoCAD.Application`）执行选区读取、活动图修改、Win32 `PrintWindow` 实景截屏与 DXF 预览，且 `cad-dxf-rs.exe` 在检测到 `acad.exe` 运行时会自动按需拉起本地 COM 桥；macOS 侧仍保留 `AcMcpBridge.bundle` Unix Socket。
- **`sketchup`（`sketchup-mcp-rs.exe`）**：
  - 无头引擎 `skp_headless_*` 运行期动态加载本机 `SketchUpAPI.dll`（自动扫描 `%ProgramFiles%\SketchUp\SketchUp *` 与 `%LOCALAPPDATA%\Programs\SketchUp*`，可用 `SKETCHUP_API_DLL` 或 `SKETCHUP_INSTALL_DIR` 覆盖）。
  - 桌面端默认零 Node，由 Rust 直连本机 Ruby 桥 `127.0.0.1:<port>`（显式设 `SKETCHUP_MCP_NATIVE_BRIDGE=1`）。
  - **三端口零冲突共存**：Windows 上自动隔离安装为 `ac_su_mcp.rb` + `ac_su_mcp/`（含 `ac_su_mcp.rbz`），默认独占端口 **`9879`**，仅识别 Windows 专属环境变量 **`AC_SKETCHUP_MCP_PORT`**（故意忽略 `sketchup-mcp-pro` 继承给 `SketchUp.exe` 的 `SKETCHUP_MCP_PORT=9876`），与 `sketchup-mcp-pro`（`9876`）和知末 `su_mcp`（`9877`）三路同时并行零冲突。
- **`photoshop`（`photoshop-mcp-rs.exe`）**：
  - 原生 Rust 视觉反馈 MCP 代理 + 零 Photoshop 离线审计 `photoshop_audit_psd`（底层调 `AC_TOOLS_BIN` 即 `ac-tools.exe psd-audit`）。
  - Windows 上默认优先走**零 Node 原生 COM 后端** `mcp\photoshop\win_ps_com_mcp.py`（通过 `pywin32` `win32com.client.Dispatch("Photoshop.Application").DoJavaScript(...)` 驱动运行中的 Adobe Photoshop，可用 `PHOTOSHOP_MCP_PYTHON` 指定 Python 解释器、`PHOTOSHOP_BIN` 指定 `Photoshop.exe`）。如需兼容旧 Node 上游，可将 `PHOTOSHOP_MCP_UPSTREAM` 指向 `node_modules\@alisaitteke\photoshop-mcp\dist\index.js`。设 `PSMCP_VISUAL=0` 可关闭视觉包装层。
- **`blender`（`scripts\blender_render.py` 与可选 Live MCP）**：
  - 后台渲染无需 MCP，直接运行 `py -3.12 "$skillDir\scripts\blender_render.py"`：Windows 按 `BLENDER_BIN` / `BLENDER_EXE` → `PATH` → `%ProgramFiles%\Blender Foundation\Blender *\blender.exe` → `%LOCALAPPDATA%\Programs\Blender Foundation\Blender *\blender.exe` 顺序自动查找 Blender；Cycles GPU 优先选择 NVIDIA **OptiX → CUDA → CPU**，同时兼容 **Blender 4.5 LTS**（`BLENDER_EEVEE_NEXT`）与 **Blender 5.x**（`BLENDER_EEVEE`）。
  - Live Blender MCP 默认端口 `9877`，可选 `blender_lab` 使用 `9878`。

### 客户端注册示例

**Codex**

```powershell
codex mcp add cad-dxf --env CAD_DRAWING_PYTHON="$cadPy" --env CAD_DRAWINGS_PY="$cadDrawings" -- "$cadBin"
codex mcp add sketchup --env SKETCHUP_MCP_TIMEOUT=600 --env SKETCHUP_MCP_NATIVE_BRIDGE=1 --env AC_SKETCHUP_MCP_PORT=9879 -- "$suBin"
codex mcp add photoshop --env ANALYTICS_DISABLED=1 --env PSMCP_FEEDBACK=0 --env PSMCP_UPDATE_CHECK=0 `
  --env PHOTOSHOP_MCP_UPSTREAM="$psUpstream" --env AC_TOOLS_BIN="$acTools" -- "$psBin"
codex mcp add blender --env BLENDER_PORT=9877 -- "$uvxBin" mcp-for-blender@2.5.2 --port 9877
```

大模型导出和渲染较慢，可在 `%USERPROFILE%\.codex\config.toml` 的 `[mcp_servers.sketchup]` 与 `[mcp_servers.blender]` 下增加 `tool_timeout_sec = 600`。

**Claude Code**

```powershell
claude mcp add --scope user --transport stdio --env CAD_DRAWING_PYTHON="$cadPy" --env CAD_DRAWINGS_PY="$cadDrawings" cad-dxf -- "$cadBin"
claude mcp add --scope user --transport stdio --env SKETCHUP_MCP_TIMEOUT=600 --env SKETCHUP_MCP_NATIVE_BRIDGE=1 --env AC_SKETCHUP_MCP_PORT=9879 sketchup -- "$suBin"
claude mcp add --scope user --transport stdio --env ANALYTICS_DISABLED=1 --env PSMCP_FEEDBACK=0 --env PSMCP_UPDATE_CHECK=0 `
  --env PHOTOSHOP_MCP_UPSTREAM="$psUpstream" --env AC_TOOLS_BIN="$acTools" photoshop -- "$psBin"
claude mcp add --scope user --transport stdio --env BLENDER_PORT=9877 blender -- "$uvxBin" mcp-for-blender@2.5.2 --port 9877
```

长时间渲染前，可在启动 Claude Code 的环境里设 `$env:MCP_TOOL_TIMEOUT = "600000"`（毫秒）。

**Google Antigravity 与 Gemini CLI**

把下列条目合并到 Antigravity 的 `%USERPROFILE%\.gemini\config\mcp_config.json` 或 Gemini CLI 的 `%USERPROFILE%\.gemini\settings.json` 的 `mcpServers` 中，并将 `<user>` 替换为实际 Windows 用户名（Gemini CLI 单独安装时将技能路径前缀由 `.gemini/config/skills/` 改为 `.gemini/skills/`）：

```json
{
  "cad-dxf": {
    "command": "C:/Users/<user>/.local/bin/cad-dxf-rs.exe",
    "args": [],
    "env": {
      "CAD_DRAWING_PYTHON": "C:/Users/<user>/AppData/Local/Programs/Python/Python312/python.exe",
      "CAD_DRAWINGS_PY": "C:/Users/<user>/.gemini/config/skills/agent-creator-win/mcp/autocad/drawings.py",
      "AUTOCAD_WIN_BRIDGE": "C:/Users/<user>/.gemini/config/skills/agent-creator-win/mcp/autocad/win_com_bridge.py",
      "AUTOCAD_MCP_SOCKET": "127.0.0.1:18765"
    }
  },
  "sketchup": {
    "command": "C:/Users/<user>/.local/bin/sketchup-mcp-rs.exe",
    "args": [],
    "env": {
      "SKETCHUP_MCP_TIMEOUT": "600",
      "SKETCHUP_MCP_NATIVE_BRIDGE": "1",
      "AC_SKETCHUP_MCP_PORT": "9879"
    }
  },
  "photoshop": {
    "command": "C:/Users/<user>/.local/bin/photoshop-mcp-rs.exe",
    "args": [],
    "env": {
      "ANALYTICS_DISABLED": "1",
      "PSMCP_FEEDBACK": "0",
      "PSMCP_UPDATE_CHECK": "0",
      "PHOTOSHOP_MCP_PYTHON": "C:/Users/<user>/AppData/Local/Programs/Python/Python312/python.exe",
      "PHOTOSHOP_MCP_UPSTREAM": "C:/Users/<user>/.gemini/config/skills/agent-creator-win/mcp/photoshop/win_ps_com_mcp.py",
      "AC_TOOLS_BIN": "C:/Users/<user>/.local/bin/ac-tools.exe"
    }
  }
}
```

> **Antigravity 兼容说明**：
> - Windows 上 `sketchup-mcp-rs.exe` 与 `ac_su_mcp` 默认使用 `9879`（可用 `AC_SKETCHUP_MCP_PORT` 覆盖），与 `sketchup-mcp-pro`（`9876`）和知末 `su_mcp`（`9877`）三路零冲突并行。
> - Antigravity 已内置官方 `blender` 插件（`blender_blender`），**请勿在 Antigravity 的 `mcp_config.json` 中混装第三方 `mcp-for-blender`**（既遵守不混装原则，也避免 `9877` 端口与知末插件冲突）；无头渲染直接调用 `scripts/blender_render.py` 即可。
> - `cad-dxf` 与 `autocad-mcp-pro` 共享 AutoCAD COM 实例零冲突；`photoshop` 与 `adobe-flue` 共享 Photoshop COM 实例零冲突。

**Hermes**

```powershell
hermes mcp add cad-dxf --command "$cadBin" --env CAD_DRAWING_PYTHON="$cadPy" --env CAD_DRAWINGS_PY="$cadDrawings"
hermes mcp add sketchup --command "$suBin" --env SKETCHUP_MCP_TIMEOUT=600 --env SKETCHUP_MCP_NATIVE_BRIDGE=1 --env AC_SKETCHUP_MCP_PORT=9879
hermes mcp add photoshop --command "$psBin" --env ANALYTICS_DISABLED=1 --env PSMCP_FEEDBACK=0 --env PSMCP_UPDATE_CHECK=0 `
  --env PHOTOSHOP_MCP_UPSTREAM="$psUpstream" --env AC_TOOLS_BIN="$acTools"
```

Blender 的参数含 `--port`。若 Hermes 把它解析成自身选项而报错，请在 Hermes 的 MCP 配置文件中将参数拆分为 `["mcp-for-blender@2.5.2", "--port", "9877"]`。

注册后重新加载 MCP 或开启新会话，确认关键工具已出现：`drawing_summary`、`autocad_status`、`autocad_live_status`、`skp_headless_info`、`skp_headless_export_obj`、`ping`、`capture_views`、`get_hierarchy`、`get_scene_info`、`photoshop_ping`、`photoshop_inspect_canvas`、`photoshop_audit_psd`。

### 版本与按需启动

CLI 包装脚本依次选择显式环境变量指定的程序、用户共享安装（`%USERPROFILE%\.local\bin\*.exe`）与技能内各 crate 的 `dist\*.exe`。需要验证某一份构建时，可用 `AC_TOOLS_BIN` 或 `SKETCHUP_MCP_RS_BIN` 指定绝对路径。CAD Worker 默认使用与 `drawings.py` 同目录的 `.venv\Scripts\python.exe`，也支持已配置的共享虚拟环境。

升级二进制后，请从新进程核对 `--version`、工具列表与提示词。Photoshop 离线审计及只读状态不依赖 Photoshop 桌面进程，正在编辑的桌面会话应保留。

## 已验证范围

- 4 个原生 Windows x64 Rust 引擎通过 `build_all.ps1` 编译并在 `%USERPROFILE%\.local\bin\` 与 crate `dist\` 双落盘，带 `--version` 与 SHA-256 校验。
- `blender_render.py` 已在 Windows Blender 4.5.9 LTS（NVIDIA OptiX GPU + `BLENDER_EEVEE_NEXT` 自动映射）通过自检与无头渲染验证，并保持对 Blender 5.x（`BLENDER_EEVEE`）与 macOS Metal 的双平台兼容。
- 桌面 COM / Ruby 桥接的执行、活动文档读写与撤销效果，建议在独立文件副本上完成实测后再用于生产项目。
