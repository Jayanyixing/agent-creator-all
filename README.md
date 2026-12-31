<div align="center">

# Agent-creator-all

**面向 macOS (Apple Silicon) 与 Windows x64 建筑、室内与工程全流程的多客户端 Agent 技能套件**

打通 **AutoCAD · SketchUp · Blender · 建筑分析图 · 方案 PPT · Photoshop 展板** 的一体化工程闭环，内置 GB/T 国标规范、L1–L4 分级验收与自动化交付校验。

[![macOS](https://img.shields.io/badge/macOS-Apple%20Silicon-000000?logo=apple)](#双平台能力对照)
[![Windows](https://img.shields.io/badge/Windows-10%2F11%20x64%20Native-0078D6?logo=windows)](#双平台能力对照)
[![Rust](https://img.shields.io/badge/Core%20Engines-4%20Native%20Rust%20Binaries-DEA584?logo=rust)](#四大-mcp-引擎矩阵)
[![Clients](https://img.shields.io/badge/Clients-Codex%20%7C%20Antigravity%20%7C%20Claude%20Code%20%7C%20Gemini%20CLI%20%7C%20Hermes-2563EB)](#快速安装与编译)
[![License: MIT](https://img.shields.io/badge/License-MIT-16A34A)](LICENSE)

[双平台对照](#双平台能力对照) · [核心引擎](#四大-mcp-引擎矩阵) · [工作流路由](#任务路由速查) · [快速安装](#快速安装与编译) · [MCP 配置](#mcp-组件启用指南) · [交付与验收](#自动化验收与交付工具) · [仓库结构](#仓库结构)

</div>

---

## 为什么做这个套件？

建筑、室内与工程设计横跨多个专业桌面软件：从 CAD 底图与施工图、SketchUp 方案建模、Blender 光影渲染，到方案汇报 PPT 和 Photoshop 竞赛展板。普通 Agent 往往只能零散执行单步命令，容易出现**单位错乱、覆盖原文件、盲写盲改、反面穿模、栅格化文字、图纸与模型脱节**等问题。

`agent-creator-all` 采用**双平台完全隔离目录**设计（[`skills/agent-creator-mac/`](skills/agent-creator-mac/SKILL.md) 与 [`skills/agent-creator-win/`](skills/agent-creator-win/README.md) 并列维护，互不干扰），把原生宿主桥接、跨软件单位交接、视觉自检闭环和国标验收门禁收口为统一工程套件，兼容 **Codex、Google Antigravity、Claude Code、Gemini CLI、Hermes** 五大客户端：

- **按目标选方法**：核查按问题读取，探索可比较多种方案；定稿模板先在副本验证样板再批量执行，逐份核对实际成果。
- **跨软件同源一致**：统一管理 `DXF/DWG → SketchUp → Blender → PPT / PSD` 的单位、原点、大坐标归零、材质烘焙与日光角度同步（`_sun.json`）。
- **双平台 4 个原生 Rust 引擎**：macOS 与 Windows 各自构建原生二进制（`ac-tools`、`cad-dxf-rs`、`photoshop-mcp-rs`、`sketchup-mcp-rs`），大幅压缩冷启动、DXF/PDF/图像解析与 PSD 审计耗时。
- **硬性 L1–L4 验收门禁**：所有交付物均有原生 Rust 加速的独立落盘审计（`ac-tools`、`sketchup-mcp-rs audit --verify-sdk`、`photoshop_audit_psd` 及同名 Python 兼容入口），未执行的检查绝不写成通过。

---

## 双平台能力对照

| 维度 | macOS (Apple Silicon) — `skills/agent-creator-mac/` | Windows 10/11 (x64) — `skills/agent-creator-win/` |
| :--- | :--- | :--- |
| **技能目录** | [`skills/agent-creator-mac/`](skills/agent-creator-mac/SKILL.md) | [`skills/agent-creator-win/`](skills/agent-creator-win/README.md) |
| **安装与同步** | [`./install.sh`](install.sh)（自动备份、旧名迁移、保留依赖） | [`.\install.ps1`](install.ps1)（PowerShell 5.1+、自动备份、新鲜度检查） |
| **Rust 构建** | [`skills/agent-creator-mac/rust/build_all.sh`](skills/agent-creator-mac/rust/build_all.sh)（4 独立 crate） | [`.\build_all.ps1`](build_all.ps1)（独立工作区 [`skills/agent-creator-win/Cargo.toml`](skills/agent-creator-win/Cargo.toml)） |
| **AutoCAD / DXF** | Rust DXF 引擎 + macOS `AcCoreConsole` + ARM64 `AcMcpBridge.bundle`（Unix Socket） | Rust DXF 引擎 + `accoreconsole.exe`（UTF-16LE 自动解码）+ [`win_com_bridge.py`](skills/agent-creator-win/mcp/autocad/win_com_bridge.py)（COM + Win32 `PrintWindow` 免抢焦点截屏 + 脱离进程自动拉起） |
| **SketchUp** | 无头动态加载 `SketchUpAPI.framework` + Rust 直连 Ruby 桥 `su_mcp`（端口 `9876`，macOS JavaScriptCore） | 无头动态加载 `SketchUpAPI.dll` + Rust 直连隔离 Ruby 桥 `ac_su_mcp`（默认端口 `9879`，`AC_SKETCHUP_MCP_PORT`，与 `9876`/`9877` 零冲突；Node `vm` + Win32 Job Object） |
| **Blender** | Apple Silicon **Metal Cycles**（Blender 5.2 / 5.3） | NVIDIA **OptiX → CUDA → CPU Cycles**（兼容 Blender 4.5 LTS `BLENDER_EEVEE_NEXT` 与 5.x） |
| **Photoshop** | Rust 视觉反馈代理 + `@alisaitteke/photoshop-mcp`（Node）+ 离线 `photoshop_audit_psd` | Rust 视觉反馈代理 + **零 Node** COM 后端 [`win_ps_com_mcp.py`](skills/agent-creator-win/mcp/photoshop/win_ps_com_mcp.py) + 离线 `photoshop_audit_psd` |
| **端口约定** | SketchUp `9876` · Blender `9877` · Blender Lab `9878` · AutoCAD Unix Socket | SketchUp `9879` · AutoCAD COM 桥 `18765` · Blender `9877` · Blender Lab `9878` · Photoshop COM 无端口 |

---

## 四大 MCP 引擎矩阵

| 软件域 | 注册名 | 内置组件 | 核心能力亮点 | 专项指南 |
| :--- | :--- | :--- | :--- | :--- |
| **AutoCAD / DXF** | `cad-dxf` | macOS: [rust/cad-dxf-rs/](skills/agent-creator-mac/rust/cad-dxf-rs/)<br>Win: [rust/cad-dxf-rs/](skills/agent-creator-win/rust/cad-dxf-rs/)（13 工具） | **三引擎合一**：① 纯 Rust DXF 解析与白纸 PNG/SVG 矢量渲染（1,191 图元建筑图 `summary` **3.9 ms / 62.7×**、`preview` 2400×1800 PNG **28.5 ms / 32.7×**）+ 懒加载 `ezdxf` 子进程（`drawing_run`）；② 原生 `AcCoreConsole` 无界面转存与只读回读；③ macOS 原生 ARM64 CRX Unix Socket 桥 / Windows `AutoCAD.Application` + `ZWCAD.Application` COM 桌面桥 | [macOS](skills/agent-creator-mac/references/headless-dxf.md) · [Win](skills/agent-creator-win/references/client-setup.md) |
| **SketchUp** | `sketchup` | macOS: [mcp/sketchup/](skills/agent-creator-mac/mcp/sketchup/)<br>Win: [mcp/sketchup/](skills/agent-creator-win/mcp/sketchup/)（60 工具） | **无头 FFI + 零 Node 桌面双引擎**：8 项磁盘工具通过本机 `SketchUpAPI.framework` / `SketchUpAPI.dll` 运行（534 万面大模型热缓存场景查询 `0.4 ms`）；40 项桌面工具 + 12 项增强工具由 Rust 直连 Ruby 桥，支持截图解码校验、导出失败回滚、降版保存回读与撤销防重放 | [macOS](skills/agent-creator-mac/references/sketchup-mcp.md) · [Win](skills/agent-creator-win/README.md) |
| **Blender** | `blender` / `blender_lab` | [blender_render.py (macOS)](skills/agent-creator-mac/scripts/blender_render.py) · [blender_render.py (Win)](skills/agent-creator-win/scripts/blender_render.py) + 32 项子技能 + 12 篇建筑可视化指南 | 后台 **Metal / OptiX / CUDA Cycles** 渲染、自动同步 SketchUp 相机/灯光/`_sun.json` 日光、sRGB→线性色值与玻璃 Thin Wall 修补；内置 `blender-skills` v2.0.0、`blender-workbench` 实物剖面复核与 `blender-reference-scene` 空间尺寸复刻 | [macOS](skills/agent-creator-mac/references/blender-render.md) · [Win](skills/agent-creator-win/references/client-setup.md) |
| **Photoshop** | `photoshop` | macOS: [rust/photoshop-mcp-rs/](skills/agent-creator-mac/rust/photoshop-mcp-rs/)<br>Win: [rust/photoshop-mcp-rs/](skills/agent-creator-win/rust/photoshop-mcp-rs/) | **原生 Rust 视觉反馈 MCP 代理**（stdio 启动 **2.25 ms vs 140.2 ms / 62.2×**）：编辑后自动返回经 Rust 严格 PNG/JPEG 解码校验的整板与 1:1 局部预览（`photoshop_inspect_canvas`），内置零 Photoshop / 零 Node 离线 PSD/PSB 审计工具 `photoshop_audit_psd`（底层直调 `ac-tools psd-audit`） | [macOS](skills/agent-creator-mac/references/photoshop-mcp.md) · [Win](skills/agent-creator-win/references/client-setup.md) |

---

## 任务路由速查

| 任务场景 | 首选路线 | 验收门禁 / 指南 |
| :--- | :--- | :--- |
| 2D DXF 新建、查询、批量改图、白纸预览 | `cad-dxf` 无界面引擎（`drawing_*`） | [dxf-qa.md](skills/agent-creator-mac/references/dxf-qa.md) · [gb-drafting-standards.md](skills/agent-creator-mac/references/gb-drafting-standards.md) |
| 原生 DWG 保留布局/外参改图、读选区、打印 PDF | `cad-dxf` 桌面桥（macOS `AcMcpBridge.bundle` / Windows `win_com_bridge.py`） | [autocad-operations.md](skills/agent-creator-mac/references/autocad-operations.md) · L1–L4 门禁 |
| 规则 DXF ↔ DWG 批量互转、无界面 AutoLISP | `autocad_convert` / `ac-tools dxf-to-dwg` / [dxf_to_dwg.py](skills/agent-creator-mac/scripts/dxf_to_dwg.py) | 只读回读比对单位、布局与实体数 |
| SketchUp 无头盘点、审计、检索、降版本与无头导出 OBJ | `sketchup` 无头 Rust 引擎（`skp_headless_*` / `sketchup-mcp-rs` CLI） | 无需启动桌面软件 · [sketchup-mcp.md](skills/agent-creator-mac/references/sketchup-mcp.md#2-无头引擎工具与-cli-速查skp_headless_零桌面依赖) |
| SketchUp 桌面方案建模、建筑改版、分析图、算量与交付 | `sketchup` 桌面实时引擎（Rust 直连 Ruby 桥） | `check_model` + `skp_headless_info` / `sketchup-mcp-rs audit --verify-sdk` + `capture_views` |
| 建筑与室内效果图 | 单张氛围探索可用原生生图/图生图；多视角、材质迭代或精确光影用三维渲染 | 定稿逐张核对几何和机位 · [渲染路线](skills/agent-creator-mac/references/pipeline-handoff.md#渲染路线) |
| SKP → Blender 导入、渲染与复刻 | `blender_render.py`（Metal / OptiX / CUDA）与 Blender MCP | [渲染指南](skills/agent-creator-mac/references/blender-render.md) · [资产核验](skills/agent-creator-mac/blender-skills/blender-asset-qa/SKILL.md) |
| 建筑分析图 | 依据勘测资料、批准图模和项目条件按需表达 | [建筑分析图制作规范](skills/agent-creator-mac/references/pipeline-handoff.md#建筑分析图制作规范) |
| 建筑方案汇报 PPTX、保版局改、带水印客户 PDF | `architecture-ppt-design` 子技能 | [architecture-ppt-design/SKILL.md](skills/agent-creator-mac/architecture-ppt-design/SKILL.md) |
| 建筑/室内竞赛与汇报展板（分层 PSD） | `photoshop`（`photoshop-mcp-rs` + `photoshop_audit_psd`） | `photoshop_audit_psd` / `ac-tools psd-audit` `--expected-text` 清零 `FAIL` |
| 跨软件全链路交付（CAD → SU → Blender → 展板/PPT） | 统一核对单位、控制点间距、大坐标归零与版本 SHA-256 | [pipeline-handoff.md](skills/agent-creator-mac/references/pipeline-handoff.md) · [delivery-review.md](skills/agent-creator-mac/references/delivery-review.md) |

---

## 快速安装与编译

首先克隆统一仓库：

```bash
git clone https://github.com/Jayanyixing/agent-creator-all.git
cd agent-creator-all
```

### macOS (Apple Silicon)

`./install.sh` 支持多客户端安装、升级和旧名（`cad-creator-mac`）安全迁移：覆盖前自动备份到 `~/.local/state/agent-creator-mac/backups/`，并保留已有 `.venv`、`node_modules`、`target/` 与 `dist/`。

```bash
# 1. 预览差异并安装/同步技能（支持 codex / antigravity / claude / gemini / hermes）
./install.sh --dry-run
./install.sh --client antigravity          # 或 codex / claude / 不带参数同步全部已装客户端

# 2. 一键编译并安装全部 4 个原生 macOS Rust 二进制到 ~/.local/bin/（需本地 cargo/rustc）
bash skills/agent-creator-mac/rust/build_all.sh
```

### Windows 10/11 (x64, PowerShell 5.1+)

`.\build_all.ps1` 一键运行工作区单测、编译 release 版 4 个 `.exe` 并安装到 `%USERPROFILE%\.local\bin\` 与各 crate `dist\`；`.\install.ps1` 支持多客户端同步、自动备份到 `%LOCALAPPDATA%\agent-creator-win\backups\` 并保留依赖目录。

```powershell
# 1. 运行工作区测试并编译安装全部 4 个原生 Windows .exe（需 Rust + MSVC Build Tools）
powershell -NoProfile -ExecutionPolicy Bypass -File .\build_all.ps1

# 2. 预演并安装到指定客户端（支持 antigravity / codex / claude / gemini / hermes / all）
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -DryRun -Client antigravity
powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Client antigravity
```

### 五大客户端技能目录速查

| 客户端 | macOS (`agent-creator-mac`) | Windows (`agent-creator-win`) |
| :--- | :--- | :--- |
| **Codex** | `~/.codex/skills/agent-creator-mac`（受 `CODEX_HOME` 影响） | `%CODEX_HOME%\skills\agent-creator-win`（默认 `%USERPROFILE%\.codex\...`） |
| **Google Antigravity** | `~/.gemini/config/skills/agent-creator-mac` | `%USERPROFILE%\.gemini\config\skills\agent-creator-win` |
| **Claude Code** | `~/.claude/skills/agent-creator-mac` | `%USERPROFILE%\.claude\skills\agent-creator-win` |
| **Gemini CLI** | `~/.gemini/skills/agent-creator-mac` | `%USERPROFILE%\.gemini\skills\agent-creator-win` |
| **Hermes** | `$HERMES_HOME/skills/agent-creator-mac`（默认 `~/.hermes/...`） | `%HERMES_HOME%\skills\agent-creator-win`（默认 `%USERPROFILE%\.hermes\...`） |

> 在 Codex 对话中也可直接输入：
> - macOS：`安装这个 Skill https://github.com/Jayanyixing/agent-creator-all/tree/main/skills/agent-creator-mac`
> - Windows：`安装这个 Skill https://github.com/Jayanyixing/agent-creator-all/tree/main/skills/agent-creator-win`

---

## MCP 组件启用指南

完整的多客户端（Codex / Antigravity / Claude Code / Gemini CLI / Hermes）注册命令与 JSON 模板请按系统查看：
- **macOS 完整配置**：[`skills/agent-creator-mac/references/client-setup.md`](skills/agent-creator-mac/references/client-setup.md)
- **Windows 完整配置**：[`skills/agent-creator-win/references/client-setup.md`](skills/agent-creator-win/references/client-setup.md) · [`skills/agent-creator-win/README.md`](skills/agent-creator-win/README.md)

各引擎安装要点速览：

1. **SketchUp (`sketchup`)**：
   - 无头工具（`skp_headless_*`）运行期动态加载本机 `SketchUpAPI.framework`（macOS）或 `SketchUpAPI.dll`（Windows），无需启动桌面 SketchUp。
   - 桌面建模使用随附 Ruby 桥（先执行 `install_sketchup_bridge(dry_run=true)` 预览安装计划）：macOS 默认监听 `127.0.0.1:9876`（`su_mcp`）；Windows 自动隔离安装为 `ac_su_mcp` 并独占默认端口 `127.0.0.1:9879`（`AC_SKETCHUP_MCP_PORT`），与 `sketchup-mcp-pro`（`9876`）及知末 `su_mcp`（`9877`）三路零冲突并行。
2. **AutoCAD / DXF (`cad-dxf`)**：
   - DXF 查询/白纸渲染（`drawing_summary` / `drawing_preview`）与 `AcCoreConsole` 无界面转存均为纯 Rust；仅 `drawing_run` 懒加载 `mcp/autocad/.venv`（Python 3.12 + `ezdxf`）。
   - 桌面实时桥：macOS 运行 `skills/agent-creator-mac/mcp/autocad/bridge/build_and_install.sh` 编译安装 ARM64 `AcMcpBridge.bundle`；Windows 自动对接 `mcp/autocad/win_com_bridge.py`（`pywin32` COM，支持 `AutoCAD.Application` / `ZWCAD.Application`）。
3. **Photoshop (`photoshop`)**：
   - 离线审计 `photoshop_audit_psd` 零 Photoshop、零 Node 依赖。
   - 桌面实时视觉反馈：macOS 在 `mcp/photoshop` 下执行 `npm ci --omit=dev --omit=optional --ignore-scripts` 并配置 `PHOTOSHOP_MCP_UPSTREAM`；Windows 默认自动对接零 Node COM 后端 `mcp/photoshop/win_ps_com_mcp.py`（`pywin32`）。
4. **Blender (`blender` / `blender_lab`)**：
   - 后台渲染无需注册 MCP，直接调用对应平台的 `scripts/blender_render.py`（macOS 走 Metal Cycles，Windows 自动优先 OptiX → CUDA → CPU）。
   - 桌面实时联动见 [macOS Blender MCP 指南](skills/agent-creator-mac/references/blender-mcp.md) / [Windows 客户端指南](skills/agent-creator-win/references/client-setup.md)（Antigravity 环境直接使用官方 `blender` 插件，不混装第三方 `mcp-for-blender`）。

---

## 自动化验收与交付工具

### 实测性能（macOS Apple Silicon Release 中位数）

| 样本 | 原路径 | 原生 Rust 路径 | 提速 |
| :--- | ---: | ---: | ---: |
| SketchUp 新进程启动至收到完整 60 项工具清单（交替 11 轮） | Node 代理 195.2 ms | Rust 直连 13.9 ms | **14.1×** |
| A1 尺寸矢量 PDF 叠图（800 条线、10 条移动，3 轮） | OmniCAD 1.3.0 734 ms | `ac-tools pdf-overlay` 28 ms | **26.2×** |
| 4000 × 3000 PNG 轮廓与像素复核并输出三份成果（3 轮） | OpenCV 脚本 3.294 s | `ac-tools img-compare` 0.352 s | **9.36×** |

> Windows 11 x64 实机验证记录（AutoCAD 2024、SketchUp 2024、Photoshop 2022、Blender 4.5.9 LTS RTX 4060 OptiX，Rust 全工作区 `168/168` 单测与集成测试通过）见 [`skills/agent-creator-win/README.md`](skills/agent-creator-win/README.md)。

### 独立验收工具速查

以下工具均可直接运行 `~/.local/bin/`（Windows 为 `%USERPROFILE%\.local\bin\`）下的原生 Rust 程序或同名 Python 兼容脚本（PDF 叠图沿用需复核时返回退出码 `2` 的约定）：

| 工具 / Python 兼容入口 | 核心能力 | 示例命令 |
| :--- | :--- | :--- |
| `sketchup-mcp-rs` / [skp_audit.py](skills/agent-creator-mac/scripts/skp_audit.py) | SKP 容器解析 + PNG 全帧解码 + `--verify-sdk`（真实 SDK 可读性验证） | `sketchup-mcp-rs audit model.skp --expected-version 2021+ --require-thumbnail --verify-sdk` |
| `ac-tools pdf-overlay` / [pdf_overlay.py](skills/agent-creator-mac/scripts/pdf_overlay.py) | [仿射配准、矢量增删与线宽差异检测](skills/agent-creator-mac/references/pdf-overlay.md) | `ac-tools pdf-overlay 改前.pdf 改后.pdf controls.json 图纸对比 --reference-page 1 --generated-page 1` |
| `ac-tools img-compare` / [compare.py](skills/agent-creator-mac/blender-workbench/scripts/compare.py) | [掩码、轮廓、质心、连通域与孔洞诊断](skills/agent-creator-mac/blender-workbench/references/inspection.md) | `ac-tools img-compare --reference 原图.png --candidate 渲染.png --spec spec.json --align bbox --out 轮廓对比` |
| `ac-tools dxf-qa` / [dxf_qa.py](skills/agent-creator-mac/scripts/dxf_qa.py) | 纯 Rust 流式 DXF 质检与对比（零 `ezdxf`：`check` **4.5 ms / 37.9×**） | `ac-tools dxf-qa check delivery.dxf --rules rules.json` |
| `ac-tools dxf-to-dwg` / [dxf_to_dwg.py](skills/agent-creator-mac/scripts/dxf_to_dwg.py) | 封装原生 `AcCoreConsole`，纯 ASCII 隔离 + `/readonly` 回读 + 超时进程树清理 | `ac-tools dxf-to-dwg input.dxf output.dwg --version 2018` |
| `ac-tools psd-audit` / [psd_audit.py](skills/agent-creator-mac/scripts/psd_audit.py) | 零 Photoshop 校验 PSD/PSB 图层树、可见文字与合成图（RLE/ZIP 解码，无需 `psd-tools`） | `ac-tools psd-audit board.psd --expected-text labels.txt --json` |
| `ac-tools delivery-version` / [delivery_version.py](skills/agent-creator-mac/scripts/delivery_version.py) | 并行 SHA-256（128 MB **16.4 ms / 4.9×**）+ stat 竞态防篡改 + 原子清单创建 | `ac-tools delivery-version verify review-R2.json` |
| `blender_render.py` ([macOS](skills/agent-creator-mac/scripts/blender_render.py) / [Win](skills/agent-creator-win/scripts/blender_render.py)) | Metal / OptiX / CUDA 无界面导入渲染，自动同步 `_cameras`/`_lights`/`_sun.json` | `python3 skills/agent-creator-mac/scripts/blender_render.py model.obj --save-blend scene.blend -o out.png` |

### 如何判断结果是否完整

- **CAD**：查询与预览分别检查 `incomplete` 和 `warnings`；若触及安全上限，按受影响块分区核实或用 `drawing_run`、原生 CAD 补查。
- **SketchUp**：检索按 `next_cursor` 续查，参见[分页和深层导出](skills/agent-creator-mac/references/sketchup-mcp.md#大模型检索与导出)。
- **PSD**：默认把 3 个组、8 个非组图层作为提示值；明确要求该下限时使用 `--strict-structure` 或 MCP 的 `strict_structure: true`。正式展板仍需独立文字清单和逐板重开，见[终稿复核](skills/agent-creator-mac/references/photoshop-mcp.md#终稿复核)。

---

## 典型使用示例

1. **大型 SketchUp 建筑改版与多视角审核**
   > 检查当前 SketchUp 模型的结构树与“星空顶”相关场景，定位吊顶构件后调整材质并开启日照，用 `capture_views` 一次拍出 4 个对比视角，跑 `check_model` 和 `sketchup-mcp-rs audit --verify-sdk` 后另存 SKP 2021 兼容版。
2. **同一方案的多视角渲染**
   > 从定稿 SKP 出五张不同视角的效果图，后续还要换两轮立面材料。保持模型几何、相机和光照一致，选择便于重复出图的方法。
3. **AutoCAD 国标施工图绘制与原生出图**
   > 通过桌面实时桥在 AutoCAD 新建公制空白图，按 GB/T 规范绘制双视图与剖视轮廓，保存 DWG、打印黑白 PDF 并完成 L1–L4 校验。
4. **已定稿模板的展板修订**
   > 统一三张展板的图例字号。先在副本验证样板，再批量调整，逐板检查断行和遮挡。其他位置保持不变，交付可编辑分层 PSD 并通过文字清单复核。

---

## 仓库结构

```text
agent-creator-all/
├── install.sh                               # macOS 多客户端安装/同步/迁移器（自动备份，保留运行依赖）
├── install.ps1                              # Windows 多客户端安装/同步器（PowerShell 5.1+，自动备份与二进制检查）
├── build_all.ps1                            # Windows 一键测试、release 编译并安装 4 个原生 Rust .exe
├── README.md                                # 双平台统一首页文档
├── LICENSE                                  # MIT License
├── skills/
│   ├── agent-creator-mac/                   # macOS Apple Silicon 原生技能套件（与 Windows 侧完全隔离）
│   │   ├── SKILL.md                         # macOS 技能主入口
│   │   ├── agents/openai.yaml               # 客户端元数据与默认提示
│   │   ├── rust/                            # build_all.sh / ac-tools / cad-dxf-rs / photoshop-mcp-rs（各 crate 独立锁文件）
│   │   ├── mcp/                             # autocad (drawings.py + ARM64 CRX 桥) / sketchup (SketchUpAPI.framework + su_mcp) / photoshop
│   │   ├── scripts/                         # Rust 分发兼容层与 blender_render.py（Metal Cycles）
│   │   ├── architecture-ppt-design/         # 建筑方案汇报 PPTX 与客户水印 PDF 子技能
│   │   ├── blender-skills/                  # 内置 EL4CTEO/blender-skills v2.0.0（32 项子技能 + 45 后台工具）
│   │   ├── blender-workbench/               # 实物照片复刻、特征点与局部径向剖面复核
│   │   ├── blender-reference-scene/         # 建筑/室内照片空间复刻与净距核对
│   │   ├── blender-library/                 # 12 篇建筑/室内 Blender 可视化指南
│   │   └── references/                      # 14 份专项工程与验收参考手册
│   └── agent-creator-win/                   # Windows x64 原生技能套件（独立 Cargo Workspace + COM/Ruby/OptiX 桥接）
│       ├── README.md                        # Windows 专项说明与实机配置指南
│       ├── SKILL.md                         # Windows 技能主入口（含 Antigravity 多工具零冲突约定）
│       ├── Cargo.toml / Cargo.lock          # Windows 统一 Rust Workspace 配置与锁文件
│       ├── agents/openai.yaml               # 客户端元数据与默认提示
│       ├── rust/                            # win_fs.rs / pipe_io.rs / paths.rs / console_io.rs / ac-tools / cad-dxf-rs / photoshop-mcp-rs
│       ├── mcp/                             # autocad (win_com_bridge.py) / sketchup (SketchUpAPI.dll + ac_su_mcp 9879) / photoshop (win_ps_com_mcp.py)
│       ├── scripts/                         # Windows 兼容包装脚本与 blender_render.py（OptiX/CUDA Cycles）
│       ├── architecture-ppt-design/         # 建筑方案汇报 PPTX 与客户水印 PDF 子技能
│       ├── blender-skills/                  # 内置 EL4CTEO/blender-skills v2.0.0
│       ├── blender-workbench/               # 实物复刻与轮廓复核
│       ├── blender-reference-scene/         # 空间复刻与净距核对
│       ├── blender-library/                 # 12 篇建筑/室内 Blender 可视化指南
│       └── references/                      # 14 份工程参考与 Windows 客户端注册手册
└── tests/                                   # 跨平台自动化单元与集成测试（rust_checks.py 自动识别 macOS / Windows）
```

---

## 测试、许可与致谢

### 自动化测试

- **macOS**：
  ```bash
  CARGO_BUILD_JOBS=2 python3 -B -m unittest discover -s tests -v
  ```
- **Windows (PowerShell)**：
  ```powershell
  cargo test --manifest-path skills\agent-creator-win\Cargo.toml --workspace --locked
  py -3.12 -B -m unittest tests/test_rust_crates.py -v
  py -3.12 skills\agent-creator-win\scripts\blender_render.py --self-test
  ```

`tests/rust_checks.py` 按当前操作系统自动选择 `skills/agent-creator-mac`（Unix）或 `skills/agent-creator-win`（Windows），也可通过 `AGENT_CREATOR_SKILL_DIR` 环境变量覆盖。离线测试可设置 `CARGO_NET_OFFLINE=true`。检查每个跳过项，模拟桥接不代表真实桌面已验收，详见 [tests/smoke-test.md](tests/smoke-test.md)。

### 许可与声明

- 本仓库基于 **[MIT License](LICENSE)** 开源（需本地 Rust/Cargo 工具链编译原生引擎）。
- **宿主软件与第三方 SDK 声明**：本仓库**不包含**任何 Trimble、Autodesk 或 Adobe 的专有 SDK、头文件或预编译二进制。无头 SketchUp 引擎仅在运行期动态加载用户本机合法安装的 `SketchUpAPI.framework`（macOS）或 `SketchUpAPI.dll`（Windows）；AutoCAD 与 Photoshop 桌面桥仅调用用户本机已安装的宿主程序与官方框架/COM 接口。
- **贡献与上游致谢**：
  - Windows x64 原生适配（`skills/agent-creator-win/`、`build_all.ps1`、`install.ps1`、Windows COM 桥与三端口隔离）由 [@beibeiggg](https://github.com/beibeiggg) 贡献；
  - AutoCAD MCP 基于 [id0o0bi/autocad-mcp](https://github.com/id0o0bi/autocad-mcp)（MIT）演进；
  - SketchUp 桌面实时桥与随附插件/漫游资产基于 [2ez4gcx/sketchup-mcp](https://github.com/2ez4gcx/sketchup-mcp)（MIT）与 [three.js](skills/agent-creator-mac/mcp/sketchup/assets/webwalk/LICENSES.txt)（MIT）；
  - Blender 子技能与参考库沿用 [EL4CTEO/blender-skills v2.0.0](https://github.com/EL4CTEO/blender-skills/releases/tag/v2.0.0)（MIT）、[arjun988/blender-skills](https://github.com/arjun988/blender-skills)（MIT）与 [1Pio/blender-workbench](https://github.com/1Pio/blender-workbench)（MIT）。
