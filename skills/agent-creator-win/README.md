<div align="center">

# Agent-creator-win

**面向 Windows x64 建筑、室内与工程全流程的多客户端 Agent 技能套件**

基于 [`Jayanyixing/agent-creator-all`](https://github.com/Jayanyixing/agent-creator-all)（原 `agent-creator-mac`）深度移植，打通 **AutoCAD · SketchUp · Blender · 建筑分析图 · 方案 PPT · Photoshop 展板** 的一体化工程闭环，内置 GB/T 国标规范、L1–L4 分级验收与自动化交付校验。

[![Windows x64](https://img.shields.io/badge/Windows-x64%20Native-0078D6?logo=windows)](README.md)
[![Rust](https://img.shields.io/badge/Core%20Engines-4%20Native%20Rust%20EXEs-DEA584?logo=rust)](#四大-mcp-引擎矩阵)
[![Clients](https://img.shields.io/badge/Clients-Antigravity%20%7C%20Codex%20%7C%20Claude%20Code%20%7C%20Gemini%20CLI%20%7C%20Hermes-2563EB)](#快速安装与同步)
[![License: MIT](https://img.shields.io/badge/License-MIT-16A34A)](../../LICENSE)

[核心能力](#四大-mcp-引擎矩阵) · [工作流路由](#任务路由速查) · [快速安装](#快速安装与同步) · [MCP 配置](#mcp-组件启用指南) · [交付与验收](#自动化验收与交付工具) · [仓库结构](#仓库结构)

</div>

---

## 为什么做这个 Windows 移植版？

建筑、室内与机械设计工作往往横跨多个专业桌面软件：从 CAD 底图与施工图、SketchUp 方案建模、Blender 光影渲染，到方案汇报 PPT 和 Photoshop 竞赛展板。普通 Agent 往往只能零散执行单步命令，容易出现**单位错乱、覆盖原文件、盲写盲改、反面穿模、栅格化文字、图纸与模型脱节**等问题。

`agent-creator-win` 将 [`Jayanyixing/agent-creator-all`](https://github.com/Jayanyixing/agent-creator-all) 的 macOS 工程能力完整移植到 **Windows x64**（并保留 `#[cfg(unix)]` / `#[cfg(windows)]` 双平台兼容），统一支持 **Google Antigravity、Codex、Claude Code、Gemini CLI、Hermes** 五大客户端：

- **4 个原生 Windows `.exe` Rust 引擎**：仓库根目录一键 `.\build_all.ps1` 编译并安装 `ac-tools.exe`、`cad-dxf-rs.exe`、`photoshop-mcp-rs.exe`、`sketchup-mcp-rs.exe` 到 `%USERPROFILE%\.local\bin\` 与各 crate `dist\`，自动输出 `--version` 与 SHA-256。
- **Windows 原生宿主桥接**：AutoCAD 桌面走 COM 桥（`win_com_bridge.py`）+ 无界面 `accoreconsole.exe`；SketchUp 无头动态加载 `SketchUpAPI.dll` + 隔离安装 `ac_su_mcp` 默认端口 `9879`（`AC_SKETCHUP_MCP_PORT`）防冲突；Photoshop 默认零 Node COM 桥（`win_ps_com_mcp.py`）+ 离线 `psd-audit`；Blender 优先 NVIDIA **OptiX → CUDA → CPU** Cycles，兼容 4.5 LTS 与 5.x。
- **跨软件同源一致**：统一管理 `DXF/DWG → SketchUp → Blender → PPT / PSD` 的单位、原点、大坐标归零、材质修补与日光角度同步（`_sun.json`）。
- **硬性 L1–L4 验收门禁**：所有交付物均有原生 Rust 加速的独立落盘审计（`ac-tools.exe`、`sketchup-mcp-rs.exe audit --verify-sdk`、`photoshop_audit_psd` 及同名 Python 兼容入口），未执行的检查绝不写成通过。

---

## 四大 MCP 引擎矩阵

| 软件域 | 注册名 | Windows 原生组件 | 核心能力亮点 | 专项指南 |
| :--- | :--- | :--- | :--- | :--- |
| **AutoCAD / DXF** | `cad-dxf` | [rust/cad-dxf-rs/](rust/cad-dxf-rs/) + [mcp/autocad/](mcp/autocad/)（`cad-dxf-rs.exe`，13 工具） | **三引擎合一**：① 纯 Rust DXF 解析与白纸 PNG/SVG 矢量渲染 + 懒加载 `.venv` `ezdxf` 子进程（`drawing_run`）；② Windows 原生 `accoreconsole.exe` 无界面 DWG/DXF 互转与 AutoLISP 回读；③ Windows AutoCAD COM 桌面桥（`mcp/autocad/win_com_bridge.py`，连接 `AutoCAD.Application` 实现免抢焦点读写与选区操作） | [headless-dxf.md](references/headless-dxf.md) |
| **SketchUp** | `sketchup` | [mcp/sketchup/](mcp/sketchup/)（`sketchup-mcp-rs.exe` 双引擎） | **无头 FFI + 零 Node 桌面桥**：8 项磁盘无头工具运行期动态加载本机 `SketchUpAPI.dll`（支持 `SKETCHUP_API_DLL` / `SKETCHUP_INSTALL_DIR`）；40 项桌面工具及 12 项增强工具由 Rust 直连隔离安装于 `ac_su_mcp/` 的 Ruby 桥（Windows 默认 `9879`，通过 `AC_SKETCHUP_MCP_PORT` 覆盖，与 `sketchup-mcp-pro` 的 `9876` 和知末 `su_mcp` 的 `9877` 三路并行零冲突） | [sketchup-mcp.md](references/sketchup-mcp.md) |
| **Blender 4.5 LTS / 5.x** | `blender` / `blender_lab` | [scripts/blender_render.py](scripts/blender_render.py) + 32 项子技能 + 12 篇建筑可视化指南 | Windows 自动发现 Blender（`BLENDER_BIN` → `PATH` → `%ProgramFiles%\Blender Foundation\Blender *\blender.exe` → 自定义回退路径），优先 **OptiX → CUDA → CPU** Cycles 后台渲染，自动兼容 Blender 4.5 LTS（`BLENDER_EEVEE_NEXT`）与 5.x（`BLENDER_EEVEE`），同步 SketchUp 相机/灯光/`_sun.json` 日光 | [blender-render.md](references/blender-render.md) |
| **Photoshop** | `photoshop` | [rust/photoshop-mcp-rs/](rust/photoshop-mcp-rs/) + [mcp/photoshop/win_ps_com_mcp.py](mcp/photoshop/win_ps_com_mcp.py)（`photoshop-mcp-rs.exe`） | **原生 Rust 视觉反馈 MCP 代理 + 零 Node Windows COM 后端**：默认通过 `win_ps_com_mcp.py`（`win32com` `Photoshop.Application.DoJavaScript`）驱动桌面 Photoshop，编辑后返回 Rust 严格校验的整板与 1:1 局部预览（`photoshop_inspect_canvas`），并内置零 Photoshop 离线审计 `photoshop_audit_psd`（底层调 `ac-tools.exe psd-audit`） | [photoshop-mcp.md](references/photoshop-mcp.md) |

> **端口约定与防冲突提醒**：Windows 上 SketchUp 隔离桥 `ac_su_mcp` 默认独占 `127.0.0.1:9879`，通过 `AC_SKETCHUP_MCP_PORT` 覆盖（自动忽略 `sketchup-mcp-pro` 继承的 `SKETCHUP_MCP_PORT=9876`，与 `9876` 和知末 `9877` 三路零冲突）；AutoCAD COM 桥默认 `127.0.0.1:18765`；Blender 桌面桥使用 `9877`（Antigravity 使用内置官方 `blender` 插件），可选 `blender_lab` 使用 `9878`；Photoshop COM 自动化不占用 TCP 端口。

---

## 任务路由速查

| 任务场景 | 首选路线 | 验收门禁 / 指南 |
| :--- | :--- | :--- |
| 2D DXF 新建、查询、批量改图、白纸预览 | `cad-dxf` 无界面引擎（`drawing_*`） | [dxf-qa.md](references/dxf-qa.md) · [gb-drafting-standards.md](references/gb-drafting-standards.md) |
| 原生 DWG 保留布局/外参改图、读选区、打印 PDF | `cad-dxf` 桌面桥（`autocad_live_*` + `win_com_bridge.py`） | [autocad-operations.md](references/autocad-operations.md) · L1–L4 门禁 |
| 规则 DXF ↔ DWG 批量互转、无界面 AutoLISP | `autocad_convert` / `ac-tools.exe dxf-to-dwg` / [dxf_to_dwg.py](scripts/dxf_to_dwg.py)（调用 `accoreconsole.exe`） | 只读回读比对单位、布局与实体数 |
| SketchUp 无头盘点、审计、检索、降版本与无头导出 OBJ | `sketchup` 无头 Rust 引擎（`skp_headless_*` / `sketchup-mcp-rs.exe` CLI + `SketchUpAPI.dll`） | 不开桌面软件 · [sketchup-mcp.md](references/sketchup-mcp.md#2-无头引擎工具与-cli-速查skp_headless_零桌面依赖) |
| SketchUp 桌面方案建模、建筑改版、分析图、算量与 SKP 交付 | `sketchup` 桌面实时引擎（Rust 直连隔离桥 `ac_su_mcp`，默认 `9879` / `AC_SKETCHUP_MCP_PORT`） | `check_model` + `skp_headless_info` / `sketchup-mcp-rs.exe audit --verify-sdk` + `capture_views` |
| 建筑与室内效果图 | 单张氛围探索可用图生图；多视角、材质迭代或精确光影用三维渲染 | 定稿逐张核对几何和机位 · [渲染路线](references/pipeline-handoff.md#渲染路线) |
| SKP → Blender 导入、OptiX/CUDA 渲染与复刻 | [blender_render.py](scripts/blender_render.py) 和 Blender MCP | [渲染指南](references/blender-render.md) · [资产核验](blender-skills/blender-asset-qa/SKILL.md) |
| 建筑分析图 | 依据勘测资料、批准图模和项目条件按需表达 | [建筑分析图制作规范](references/pipeline-handoff.md#建筑分析图制作规范) |
| 建筑方案汇报 PPTX、保版局改、带水印客户 PDF | `architecture-ppt-design` 子技能 | [architecture-ppt-design/SKILL.md](architecture-ppt-design/SKILL.md) |
| 建筑/室内竞赛与汇报展板（分层 PSD） | `photoshop`（`photoshop-mcp-rs.exe` + `win_ps_com_mcp.py` + `photoshop_audit_psd`） | `photoshop_audit_psd` / `ac-tools.exe psd-audit` / [psd_audit.py](scripts/psd_audit.py) `--expected-text` 清零 `FAIL` |
| 跨软件全链路交付（CAD → SU → Blender → 展板/PPT） | 统一核对单位、控制点间距、大坐标归零与版本 SHA-256 | [pipeline-handoff.md](references/pipeline-handoff.md) · [delivery-review.md](references/delivery-review.md) |

---

## 快速安装与同步

### 1. 一键编译全部 4 个原生 Windows Rust 引擎（`build_all.ps1`）

需要 Windows Rust 工具链（`rustup` / `cargo` + Visual Studio C++ Build Tools）。脚本完全兼容 Windows PowerShell 5.1：

```powershell
# 跑工作区单测 + release 编译，安装到 %USERPROFILE%\.local\bin\ 和各 crate dist\，并输出版本与 SHA-256
powershell -NoProfile -ExecutionPolicy Bypass -File .\build_all.ps1

# 跳过单测或仅重编部分 crate
powershell -NoProfile -ExecutionPolicy Bypass -File .\build_all.ps1 -SkipTests
powershell -NoProfile -ExecutionPolicy Bypass -File .\build_all.ps1 -SkipTests -Crates ac-tools,cad-dxf-rs
```

### 2. 多客户端安装与更新（`install.ps1`）

`install.ps1` 支持单/多客户端安装与安全更新：覆盖已有安装前自动备份到 `%LOCALAPPDATA%\agent-creator-win\backups\<timestamp>\`，保留 `.venv`、`node_modules`、`dist`、`target`，并自动检查 4 个 Rust 二进制是否缺失或落后于源码：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -DryRun -Client antigravity
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Client antigravity
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Client antigravity,codex
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Client all -SkipBuild
```

| 客户端 | Windows 用户级技能目录 |
| :--- | :--- |
| Google Antigravity | `%USERPROFILE%\.gemini\config\skills\agent-creator-win` |
| Codex | `%CODEX_HOME%\skills\agent-creator-win`（默认 `%USERPROFILE%\.codex\skills\agent-creator-win`） |
| Claude Code | `%USERPROFILE%\.claude\skills\agent-creator-win` |
| Gemini CLI | `%USERPROFILE%\.gemini\skills\agent-creator-win` |
| Hermes | `%HERMES_HOME%\skills\agent-creator-win`（默认 `%USERPROFILE%\.hermes\skills\agent-creator-win`） |

---

## MCP 组件启用指南

完整的多客户端（Antigravity / Codex / Claude Code / Gemini CLI / Hermes）注册命令与 JSON 片段见 **[Windows 客户端配置指南](references/client-setup.md)**。

### 1. SketchUp Rust 无头 + 桌面双引擎 MCP（`sketchup`）

1. 运行 `.\build_all.ps1 -Crates sketchup-mcp-rs` 生成 `%USERPROFILE%\.local\bin\sketchup-mcp-rs.exe`。
2. 无头工具（`skp_headless_*`）运行期自动查找并加载本机 `SketchUpAPI.dll`（也可通过 `SKETCHUP_API_DLL` 或 `SKETCHUP_INSTALL_DIR` 指定），无需启动桌面 SketchUp。
3. 桌面建模使用[随附的 Ruby 桥](mcp/sketchup/assets/bridge/)（Windows 默认隔离安装为 `ac_su_mcp.rb` + `ac_su_mcp/`，独占端口 `9879`，自动忽略 `sketchup-mcp-pro` 继承的 `SKETCHUP_MCP_PORT=9876`），Rust 零 Node 直连 `127.0.0.1:9879`（可用 `AC_SKETCHUP_MCP_PORT` 覆盖），与 `sketchup-mcp-pro`（`9876`）和知末 `su_mcp`（`9877`）三路零冲突并行。

### 2. AutoCAD / DXF 原生 Rust MCP 与 Windows COM 桌面桥（`cad-dxf`）

`cad-dxf-rs.exe` 已内置纯 Rust DXF 解析/PNG/SVG 渲染与 Windows `accoreconsole.exe` 无界面封装；仅 `drawing_run` 懒加载本地 Python `.venv`，桌面实时读写使用 Windows AutoCAD COM 桥（`mcp\autocad\win_com_bridge.py`）：

```powershell
cd skills\agent-creator-win\mcp\autocad
uv venv --python 3.12
uv pip install --python .venv\Scripts\python.exe -r requirements.txt
```

将客户端 `cad-dxf` 指向 `%USERPROFILE%\.local\bin\cad-dxf-rs.exe`，按需设置 `CAD_DRAWING_PYTHON` 与 `CAD_DRAWINGS_PY`。

### 3. Photoshop 原生 Rust 视觉反馈 MCP + 零 Node COM 后端（`photoshop`）

- **离线审计**：`photoshop_audit_psd`（底层调 `ac-tools.exe psd-audit`）完全不依赖 Photoshop 与 Node.js。
- **实时桌面编辑**：Windows 上 `photoshop-mcp-rs.exe` 默认自动对接零 Node 的 [win_ps_com_mcp.py](mcp/photoshop/win_ps_com_mcp.py)（基于 `pywin32` `Photoshop.Application.DoJavaScript`），无需安装 Node 依赖；如需切换旧 Node 上游，可显式设置 `PHOTOSHOP_MCP_UPSTREAM`。

### 4. Blender 后台 OptiX/CUDA 渲染与可选 Live MCP

- 后台渲染无需配置 MCP，直接运行 `py -3.12 skills\agent-creator-win\scripts\blender_render.py`（自动按 `BLENDER_BIN` / `BLENDER_EXE` → `PATH` → `%ProgramFiles%\Blender Foundation\Blender *\blender.exe` → `%LOCALAPPDATA%\Programs\Blender Foundation\Blender *\blender.exe` 查找 Blender，自动启用 **OptiX → CUDA → CPU**，兼容 Blender 4.5 LTS 与 5.x）：
  ```powershell
  py -3.12 skills\agent-creator-win\scripts\blender_render.py --self-test
  py -3.12 skills\agent-creator-win\scripts\blender_render.py model.obj --save-blend scene.blend -o out.png
  ```
- 需要桌面实时联动时按 [blender-mcp.md](references/blender-mcp.md) 注册 `blender`（端口 `9877`）及可选 `blender_lab`（端口 `9878`）。

---

## 自动化验收与交付工具

以下工具可直接调用 `%USERPROFILE%\.local\bin\` 下的原生 `.exe` 或使用同名 Python 兼容入口。PDF 叠图沿用需复核时返回 2 的约定，其他工具的退出码见各自说明。

| 工具 / Python 兼容入口 | Windows 原生 Rust / Python 能力 | 示例命令（PowerShell） |
| :--- | :--- | :--- |
| `sketchup-mcp-rs.exe` / [skp_audit.py](scripts/skp_audit.py) | 原生 Rust 容器解析 + PNG 缩略图解码 + `--verify-sdk`（`SketchUpAPI.dll` 可读性验证） | `sketchup-mcp-rs.exe audit model.skp --expected-version 2021+ --require-thumbnail --verify-sdk` |
| `ac-tools.exe pdf-overlay` / [pdf_overlay.py](scripts/pdf_overlay.py) | [仿射配准、线段与线宽差异](references/pdf-overlay.md) | `ac-tools.exe pdf-overlay before.pdf after.pdf controls.json diff_out --reference-page 1 --generated-page 1` |
| `ac-tools.exe img-compare` / [compare.py](blender-workbench/scripts/compare.py) | [掩码、轮廓、质心、连通域与孔洞](blender-workbench/references/inspection.md) | `ac-tools.exe img-compare --reference ref.png --candidate cand.png --spec spec.json --align bbox --out cmp_out` |
| `ac-tools.exe dxf-qa` / [dxf_qa.py](scripts/dxf_qa.py) | 纯 Rust 流式 DXF 质检与对比（零 `ezdxf` 依赖） | `ac-tools.exe dxf-qa check delivery.dxf --rules rules.json` |
| `ac-tools.exe dxf-to-dwg` / [dxf_to_dwg.py](scripts/dxf_to_dwg.py) | 原生 Rust 封装 Windows `accoreconsole.exe`，纯 ASCII 隔离 + `/readonly` 回读 + Job Object 超时清理 | `ac-tools.exe dxf-to-dwg input.dxf output.dwg --version 2018` |
| `ac-tools.exe psd-audit` / [psd_audit.py](scripts/psd_audit.py) | 零 Photoshop 校验 PSD/PSB 图层、可见文字与合成图（RLE/ZIP 解码，无需 `psd-tools`） | `ac-tools.exe psd-audit board.psd --expected-text labels.txt --json` |
| `ac-tools.exe delivery-version` / [delivery_version.py](scripts/delivery_version.py) | 并行 SHA-256 + 原子清单创建与防篡改校验 | `ac-tools.exe delivery-version verify review-R2.json` |
| [blender_render.py](scripts/blender_render.py) | Windows OptiX/CUDA Cycles 无界面导入渲染（兼容 Blender 4.5 LTS / 5.x），同步 `_cameras`/`_lights`/`_sun.json` | `py -3.12 skills\agent-creator-win\scripts\blender_render.py model.obj --save-blend scene.blend -o out.png` |

### 如何判断结果是否完整

- CAD 查询与预览分别检查 `incomplete` 和 `warnings`。若触及安全上限，按受影响块分区核实或用 `drawing_run`、原生 CAD 补查。
- SketchUp 检索按 `next_cursor` 续查，参见[分页和深层导出](references/sketchup-mcp.md#大模型检索与导出)。
- PSD 默认把 3 个组、8 个非组图层作为提示值。明确要求该下限时使用 `--strict-structure` 或 MCP 的 `strict_structure: true`。正式展板仍需独立文字清单和逐板重开，见[终稿复核](references/photoshop-mcp.md#终稿复核)。

---

## 仓库结构

```text
agent-creator-all/
├── build_all.ps1                            # Windows PowerShell 5.1 一键测试、release 构建并安装 4 个 .exe
├── install.ps1                              # Windows 多客户端安装/同步器（自动备份、保留依赖、检查二进制新鲜度）
├── install.sh                               # macOS 多客户端安装/同步器
├── README.md                                # 双平台总览文档
├── LICENSE                                  # MIT License (Copyright (c) 2026 Jayanyixing)
├── skills/agent-creator-win/
│   ├── Cargo.toml / Cargo.lock              # Windows Rust Workspace（聚合 4 个原生 Windows/跨平台 crate）
│   ├── README.md                            # 本说明文档
│   ├── SKILL.md                             # 主入口：任务范围、工具选择、验收与汇报
│   ├── agents/openai.yaml                   # 客户端元数据与默认提示
│   ├── rust/
│   │   ├── win_fs.rs / pipe_io.rs / paths.rs / console_io.rs   # Windows/Unix 跨平台底层模块
│   │   ├── ac-tools/                        # 原生 Rust CLI 验收工具集（psd-audit / dxf-qa / dxf-to-dwg / pdf-overlay / img-compare / delivery-version）
│   │   ├── cad-dxf-rs/                      # 原生 Rust AutoCAD & DXF 三引擎 MCP
│   │   └── photoshop-mcp-rs/                # 原生 Rust Photoshop 视觉反馈 MCP + 离线 PSD 审计
│   ├── mcp/
│   │   ├── autocad/                         # drawings.py Worker + Windows COM 桌面桥（win_com_bridge.py）
│   │   ├── sketchup/                        # 原生 Rust 无头（SketchUpAPI.dll FFI）+ 桌面双引擎 MCP 与隔离 Ruby 桥（ac_su_mcp）
│   │   └── photoshop/                       # 零 Node Windows COM 后端（win_ps_com_mcp.py）+ 兼容 JS 反馈对照测试
│   ├── scripts/                             # skp_audit / dxf_qa / dxf_to_dwg / psd_audit / delivery_version 与 blender_render（OptiX/CUDA/Metal）
│   ├── architecture-ppt-design/             # 建筑方案汇报 PPTX 与客户水印 PDF 子技能
│   ├── blender-skills/                      # 内置 EL4CTEO/blender-skills v2.0.0（32 项子技能 + 45 后台工具）
│   ├── blender-workbench/                   # 实物照片复刻、特征点与局部径向剖面复核
│   ├── blender-reference-scene/             # 建筑/室内照片空间复刻与净距核对
│   ├── blender-library/                     # 12 篇建筑/室内 Blender 可视化指南
│   └── references/                          # 14 份专项工程与验收参考手册（GB/T、CAD、SU、Blender、PS、交接、客户端）
└── tests/                                   # 自动化单元与集成测试（rust_checks.py 自动识别 Windows / macOS）
```

---

## 测试、许可与上游致谢

在 PowerShell 中运行 Rust 工作区测试与自检：

```powershell
# 刷新 PATH 后运行全工作区 Rust 单测
$env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' + [Environment]::GetEnvironmentVariable('Path', 'User')
cargo test --manifest-path skills\agent-creator-win\Cargo.toml --workspace --locked

# Blender 渲染器内置自检
py -3.12 skills\agent-creator-win\scripts\blender_render.py --self-test

# 安装器空跑验证
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -DryRun -Client antigravity

# Python 测试套件（需按测试项准备对应依赖）
py -3.12 -B -m unittest tests/test_rust_crates.py -v
```

- **开源协议**：本目录沿用 **[MIT License](../../LICENSE)**（`Copyright (c) 2026 Jayanyixing`），是 [`Jayanyixing/agent-creator-all`](https://github.com/Jayanyixing/agent-creator-all) 的 Windows x64 原生套件。
- **宿主软件与第三方 SDK 声明**：本仓库**不包含**任何 Trimble、Autodesk 或 Adobe 的专有 SDK、头文件或预编译二进制。无头 SketchUp 引擎仅在运行期动态加载用户本机合法安装的 `SketchUpAPI.dll`（macOS 为 `SketchUpAPI.framework`），AutoCAD 与 Photoshop 自动化仅调用用户本机已安装的宿主程序与官方 COM / `accoreconsole.exe` 接口。
- **上游致谢**：
  - 核心架构、Rust 引擎与全套工程规范源自 **[Jayanyixing/agent-creator-all](https://github.com/Jayanyixing/agent-creator-all)**（原 `agent-creator-mac`，MIT）；
  - AutoCAD MCP 基于 [id0o0bi/autocad-mcp](https://github.com/id0o0bi/autocad-mcp)（MIT）演进；
  - SketchUp 桌面实时桥与随附插件/漫游资产基于 [2ez4gcx/sketchup-mcp](https://github.com/2ez4gcx/sketchup-mcp)（MIT）与 [three.js](mcp/sketchup/assets/webwalk/LICENSES.txt)（MIT），无头引擎动态调用本机已安装的 Trimble `SketchUpAPI.dll`；
  - Blender 子技能与参考库沿用 [EL4CTEO/blender-skills v2.0.0](https://github.com/EL4CTEO/blender-skills/releases/tag/v2.0.0)（MIT）、[arjun988/blender-skills](https://github.com/arjun988/blender-skills)（MIT）与 [1Pio/blender-workbench](https://github.com/1Pio/blender-workbench)（MIT）。
- 冒烟测试说明见 [tests/smoke-test.md](../../tests/smoke-test.md)。
