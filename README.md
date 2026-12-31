<div align="center">

# Agent-creator-mac

**面向 macOS 建筑、室内与工程全流程的多客户端 Agent 技能套件**

打通 **AutoCAD · SketchUp · Blender · 建筑分析图 · 方案 PPT · Photoshop 展板** 的一体化工程闭环，内置 GB/T 国标规范、L1–L4 分级验收与自动化交付校验。

[![macOS](https://img.shields.io/badge/macOS-Apple%20Silicon-000000?logo=apple)](https://github.com/Jayanyixing/agent-creator-all)
[![Windows](https://img.shields.io/badge/Windows-x64%20Native-0078D6?logo=windows)](#windows-x64-支持skillsagent-creator-win)
[![Rust](https://img.shields.io/badge/Core%20Engines-4%20Native%20Rust%20Binaries-DEA584?logo=rust)](#四大-mcp-引擎矩阵)
[![Clients](https://img.shields.io/badge/Clients-Codex%20%7C%20Antigravity%20%7C%20Claude%20Code%20%7C%20Gemini%20CLI%20%7C%20Hermes-2563EB)](#快速安装与同步)
[![License: MIT](https://img.shields.io/badge/License-MIT-16A34A)](LICENSE)

[核心能力](#四大-mcp-引擎矩阵) · [工作流路由](#任务路由速查) · [快速安装](#快速安装与同步) · [MCP 配置](#mcp-组件启用指南) · [交付与验收](#自动化验收与交付工具) · [仓库结构](#仓库结构)

</div>

---

## 为什么做这个技能？

建筑、室内与机械设计工作往往横跨多个专业桌面软件：从 CAD 底图与施工图、SketchUp 方案建模、Blender 光影渲染，到方案汇报 PPT 和 Photoshop 竞赛展板。普通 Agent 往往只能零散执行单步命令，容易出现**单位错乱、覆盖原文件、盲写盲改、反面穿模、栅格化文字、图纸与模型脱节**等问题。

`agent-creator-mac` 把 macOS 上的原生软件桥接、跨软件单位交接、视觉自检闭环和国标验收门禁收口成一个统一技能，兼容 **Codex、Google Antigravity、Claude Code、Gemini CLI、Hermes** 五大客户端：

- **按目标选方法**。核查按问题读取，探索可比较多种方案。可组合专用工具和脚本。定稿模板先验证样板再批量执行，逐份检查实际成果。
- **跨软件同源一致**：统一管理 `DXF/DWG → SketchUp → Blender → PPT / PSD` 的单位、原点、大坐标归零、材质烘焙与日光角度同步（`_sun.json`）。
- **四个本机 Rust 程序**。用 `skills/agent-creator-mac/rust/build_all.sh` 构建 SketchUp、CAD、Photoshop 与 `ac-tools`。各应用仍使用对应宿主功能，Photoshop 桌面代理保留原有 Node 上游。
- **硬性 L1–L4 验收门禁**：所有交付物均有原生 Rust 加速的独立落盘审计（`ac-tools` / `sketchup-mcp-rs audit --verify-sdk` / `photoshop_audit_psd` 及同名 Python 兼容入口 `dxf_qa.py`、`skp_audit.py`、`psd_audit.py`、`delivery_version.py`、`blender-asset-qa`），未执行的检查绝不写成通过。

---

## 四大 MCP 引擎矩阵

| 软件域 | 注册名 | 技能内置组件 | 核心能力亮点与实测性能 | 专项指南 |
| :--- | :--- | :--- | :--- | :--- |
| **AutoCAD / DXF** | `cad-dxf` | [rust/cad-dxf-rs/](skills/agent-creator-mac/rust/cad-dxf-rs/) + [mcp/autocad/](skills/agent-creator-mac/mcp/autocad/)（原生 Rust `cad-dxf-rs`，13 工具） | **Rust 三引擎合一**：① 纯 Rust DXF 解析与白纸 PNG/SVG 矢量渲染（1,191 图元建筑图 `summary` **3.9 ms / 62.7x**、`preview` 2400×1800 PNG **28.5 ms / 32.7x**、SVG **6.4 ms**）+ 懒加载 `ezdxf` 隔离子进程（`drawing_run`）；② macOS 原生 `AcCoreConsole` 无界面转存回读；③ 原生 Unix Socket 直连 ARM64 `AcMcpBridge.bundle` 桌面桥（免抢焦点、单步 `Cmd+Z` 撤销组、无损选区） | [headless-dxf.md](skills/agent-creator-mac/references/headless-dxf.md) |
| **SketchUp** | `sketchup` | [Rust 双引擎](skills/agent-creator-mac/mcp/sketchup/) | 8 项磁盘工具通过本机 SDK 运行。40 项桌面工具及 12 项增强工具默认由 Rust 直连 Ruby 桥，无需 Node。保留截图解码、导出回滚、保存回读和撤销防重放。 | [SketchUp 指南](skills/agent-creator-mac/references/sketchup-mcp.md) |
| **Blender 5.2/5.3** | `blender` / `blender_lab` | [scripts/blender_render.py](skills/agent-creator-mac/scripts/blender_render.py) + 32 项子技能 + 12 篇建筑可视化指南 | Apple Silicon **Metal Cycles** 后台渲染（原生 `bpy` 运行时）、自动同步 SketchUp 相机/灯光/`_sun.json` 日光、sRGB→线性色值与玻璃 Thin Wall 修补；内置 `blender-skills` v2.0.0、`blender-workbench` 实物剖面复核与 `blender-reference-scene` 空间尺寸复刻 | [blender-render.md](skills/agent-creator-mac/references/blender-render.md) |
| **Photoshop** | `photoshop` | [rust/photoshop-mcp-rs/](skills/agent-creator-mac/rust/photoshop-mcp-rs/) + [mcp/photoshop/](skills/agent-creator-mac/mcp/photoshop/)（原生 Rust `photoshop-mcp-rs`） | **原生 Rust 视觉反馈 MCP 代理**（stdio 启动 **2.25 ms vs 140.2 ms / 62.2x**，零 `prototype` monkey-patch）：懒加载 `@alisaitteke/photoshop-mcp` 1.7.38，编辑后自动返回经 Rust 严格 PNG/JPEG 解码校验的整板预览与 1:1 局部裁图（`photoshop_inspect_canvas`），并内置零 Photoshop/零 Node 的离线 PSD 审计工具 `photoshop_audit_psd`（底层直调 `ac-tools psd-audit`） | [photoshop-mcp.md](skills/agent-creator-mac/references/photoshop-mcp.md) |

> **端口约定防冲突**：SketchUp 桥使用 `127.0.0.1:9876`，Blender 桌面桥使用 `9877`，可选 Blender Lab 隔离会话使用 `9878`；AutoCAD 实时桥使用本地 Unix Domain Socket。

---

## 任务路由速查

| 任务场景 | 首选路线 | 验收门禁 / 指南 |
| :--- | :--- | :--- |
| 2D DXF 新建、查询、批量改图、白纸预览 | `cad-dxf` 无界面引擎（`drawing_*`） | [dxf-qa.md](skills/agent-creator-mac/references/dxf-qa.md) · [gb-drafting-standards.md](skills/agent-creator-mac/references/gb-drafting-standards.md) |
| 原生 DWG 保留布局/外参改图、读选区、打印 PDF | `cad-dxf` 桌面桥（`autocad_live_*` + `AcMcpBridge.bundle`） | [autocad-operations.md](skills/agent-creator-mac/references/autocad-operations.md) · L1–L4 门禁 |
| 规则 DXF ↔ DWG 批量互转、无界面 AutoLISP | `autocad_convert` / [dxf_to_dwg.py](skills/agent-creator-mac/scripts/dxf_to_dwg.py) | 只读回读比对单位、布局与实体数 |
| SketchUp 无头盘点、审计、检索、降版本与无头导出 OBJ | `sketchup` 无头 Rust 引擎（`skp_headless_*` / `sketchup-mcp-rs` CLI） | 不开桌面软件，534 万面大模型热缓存场景查询 `0.4 ms` · [sketchup-mcp.md](skills/agent-creator-mac/references/sketchup-mcp.md#2-无头引擎工具与-cli-速查skp_headless_零桌面依赖) |
| SketchUp 桌面方案建模、建筑改版、分析图、算量与 SKP 交付 | `sketchup` 桌面实时引擎（Rust 直连 Ruby 桥） | `check_model` + `skp_headless_info` / `sketchup-mcp-rs audit` + `capture_views` |
| 建筑与室内效果图 | 单张氛围探索可用图生图。多视角、材质迭代或精确光影可直接用三维渲染 | 定稿逐张核对几何和机位 · [渲染路线](skills/agent-creator-mac/references/pipeline-handoff.md#渲染路线) |
| SKP → Blender 导入、渲染与复刻 | [blender_render.py](skills/agent-creator-mac/scripts/blender_render.py) 和 Blender MCP | [渲染指南](skills/agent-creator-mac/references/blender-render.md) · [资产核验](skills/agent-creator-mac/blender-skills/blender-asset-qa/SKILL.md) |
| 建筑分析图 | 依据勘测资料、批准图模和项目条件按需表达 | [建筑分析图制作规范](skills/agent-creator-mac/references/pipeline-handoff.md#建筑分析图制作规范) |
| 建筑方案汇报 PPTX、保版局改、带水印客户 PDF | `architecture-ppt-design` 子技能 | [architecture-ppt-design/SKILL.md](skills/agent-creator-mac/architecture-ppt-design/SKILL.md) |
| 建筑/室内竞赛与汇报展板（分层 PSD） | `photoshop`（原生 Rust `photoshop-mcp-rs` + `photoshop_audit_psd`） | `photoshop_audit_psd` / `ac-tools psd-audit` / [psd_audit.py](skills/agent-creator-mac/scripts/psd_audit.py) `--expected-text` 清零 `FAIL` |
| 跨软件全链路交付（CAD → SU → Blender → 展板/PPT） | 统一核对单位、控制点间距、大坐标归零与版本 SHA-256 | [pipeline-handoff.md](skills/agent-creator-mac/references/pipeline-handoff.md) · [delivery-review.md](skills/agent-creator-mac/references/delivery-review.md) |

---

## 快速安装与同步

### 1. 克隆并同步到本机客户端

`./install.sh` 支持一键安装、升级和旧名（`cad-creator-mac`）安全迁移：覆盖前自动备份到 `~/.local/state/agent-creator-mac/backups/`，并自动保留已安装的 `mcp/photoshop/node_modules`、`mcp/autocad/.venv` 与编译产物。

```bash
git clone https://github.com/Jayanyixing/agent-creator-mac.git
cd agent-creator-mac

./install.sh --dry-run                # 先预览各客户端差异
./install.sh                          # 同步所有已安装本技能的客户端
./install.sh --client codex           # 新装或指定同步 Codex
./install.sh --client antigravity     # 新装或指定同步 Google Antigravity
./install.sh --client claude          # 新装或指定同步 Claude Code
```

| 客户端 | 用户级技能目录 |
| :--- | :--- |
| Codex | `~/.codex/skills/agent-creator-mac`（受 `CODEX_HOME` 影响） |
| Google Antigravity | `~/.gemini/config/skills/agent-creator-mac` |
| Claude Code | `~/.claude/skills/agent-creator-mac` |
| Gemini CLI | `~/.gemini/skills/agent-creator-mac` |
| Hermes | `$HERMES_HOME/skills/agent-creator-mac`（默认 `~/.hermes/skills/agent-creator-mac`） |

> 在 Codex 对话中也可直接输入：`安装这个 Skill https://github.com/Jayanyixing/agent-creator-mac/tree/main/skills/agent-creator-mac`

---

## MCP 组件启用指南

完整的多客户端（Codex / Antigravity / Claude Code / Gemini CLI / Hermes）注册命令与 JSON 片段见 **[客户端配置指南](skills/agent-creator-mac/references/client-setup.md)**。

### 一键编译并安装全部 4 个原生 Rust 引擎

需要本机 Rust 工具链（`rustc`/`cargo`）：

```bash
bash "<skill_dir>/rust/build_all.sh"
```

一次性在 release 模式编译并安装 `~/.local/bin/{sketchup-mcp-rs,ac-tools,cad-dxf-rs,photoshop-mcp-rs}`（同时写入各 crate 的 `dist/` 并输出版本号 + Git SHA + SHA-256）。`./install.sh` 会自动跟踪 4 个 Rust crate 的源码/清单指纹，仅在有变动或缺失二进制时提示重编，并保留各 `target/` 与 `dist/`。

### 1. SketchUp Rust 无头 + 桌面双引擎 MCP（`sketchup`）

1. **单独重编（可选）**：`bash "<skill_dir>/mcp/sketchup/build_and_install.sh"`，产物安装至 `~/.local/bin/sketchup-mcp-rs`（动态 `dlopen` 本机 `SketchUpAPI.framework`，纯无头工具 `skp_headless_*` 无需 Node 也无需启动桌面 SketchUp）。
2. 桌面建模使用[随附的 Ruby 桥](skills/agent-creator-mac/mcp/sketchup/assets/bridge/)。可先用 `install_sketchup_bridge(dry_run=true)` 查看安装计划。安装或更新插件后重启 SketchUp，保留访问令牌验证。
3. 客户端启动 `~/.local/bin/sketchup-mcp-rs`。桌面端默认零 Node，直连 `127.0.0.1:9876`。Rust 负责协议、输入检查、文件读写及导出，部分复杂计算在进程内用 macOS JavaScriptCore 运行随包的 MIT 算法。只在显式指定 `SKETCHUP_MCP_UPSTREAM` 且未设 `SKETCHUP_MCP_NATIVE_BRIDGE=1` 时启动旧 Node 代理。见[配置与兼容开关](skills/agent-creator-mac/references/client-setup.md#mcp-注册)。

### 2. AutoCAD / DXF 原生 Rust MCP 与桌面桥接（`cad-dxf`）

`cad-dxf-rs` 已将 `drawing_summary`、`drawing_preview`（PNG/SVG）、`AcCoreConsole` 无界面引擎及 Unix Socket 桌面桥全部原生化；仅任意 Python `ezdxf` 脚本执行（`drawing_run`）会懒加载本地 `.venv` Worker：

```bash
cd "<skill_dir>/mcp/autocad"
uv venv --python 3.12
uv pip install --python .venv/bin/python -r requirements.txt

# 编译并安装原生 ARM64 ObjectARX/CRX 插件（随 AutoCAD for Mac 自动加载）
./bridge/build_and_install.sh
```

将客户端 `cad-dxf` `command` 指向 `~/.local/bin/cad-dxf-rs`，并按需设置 `CAD_DRAWING_PYTHON` 与 `CAD_DRAWINGS_PY`。

### 3. Photoshop 原生 Rust 视觉反馈 MCP（`photoshop`）

```bash
cd "<skill_dir>/mcp/photoshop"
npm ci --omit=dev --omit=optional --ignore-scripts
node --test feedback.test.mjs
```

将客户端的 `photoshop` 入口指向 `~/.local/bin/photoshop-mcp-rs`，配置 `PHOTOSHOP_MCP_UPSTREAM="$skill_dir/mcp/photoshop/node_modules/@alisaitteke/photoshop-mcp/dist/index.js"` 与 `AC_TOOLS_BIN="$HOME/.local/bin/ac-tools"`（设 `PSMCP_VISUAL=0` 可回退原版）。

### 4. Blender 后台渲染与可选 Live MCP

- 后台 Metal Cycles 渲染无需配置 MCP，直接运行 `scripts/blender_render.py`（使用 Blender 原生 `bpy` 运行时，已在 Blender 5.3.0 Apple Silicon 实测）；
- 需要桌面实时联动时按 [blender-mcp.md](skills/agent-creator-mac/references/blender-mcp.md) 注册 `blender`（端口 `9877`）及可选 `blender_lab`（端口 `9878`）。

---

## 自动化验收与交付工具

### 本机实测

下表按 release 版本的端到端耗时中位数计算。测试负载、图像复杂度和机器状态会影响结果。

| 样本 | 原路径 | 新路径 | 倍数 |
| --- | ---: | ---: | ---: |
| SketchUp 新进程启动至收到完整 60 项工具清单，交替 11 轮 | Node 代理 195.2 ms | Rust 直连 13.9 ms | 14.1× |
| A1 尺寸矢量页，800 条线、10 条移动，3 轮 | OmniCAD 1.3.0 734 ms | `pdf-overlay` 28 ms | 26.2× |
| 4000 × 3000 PNG，HSV、透明度、局部区域、标记点、包围盒对齐并写出三份成果，3 轮 | 已装依赖的 OpenCV 脚本 3.294 s | `img-compare` 0.352 s | 9.36× |

SketchUp 使用随机端口的模拟桥。从进程启动到首次工具 `ping` 回执的中位数为 201.8 ms 和 15.0 ms。PDF 两版均检出 10 条缺失和 10 条新增，默认 PNG 分别为 1400 × 1011 和 2328 × 1652。两种对比都不需要安装旧版 Python 图像或 PDF 依赖。


以下工具可直接调用 Rust 程序或使用对应的 Python 入口。PDF 叠图沿用需复核时返回 2 的约定，其他工具的退出码见各自说明。

| 工具 / Python 兼容入口 | 原生 Rust 引擎与实测提速 | 示例命令 |
| :--- | :--- | :--- |
| `sketchup-mcp-rs` / [skp_audit.py](skills/agent-creator-mac/scripts/skp_audit.py) | 原生 Rust 容器 + PNG 全帧解码 + `--verify-sdk`（`SketchUpAPI.framework` 可读性验证） | `sketchup-mcp-rs audit model.skp --expected-version 2021+ --require-thumbnail --verify-sdk` |
| `ac-tools pdf-overlay` / [pdf_overlay.py](skills/agent-creator-mac/scripts/pdf_overlay.py) | [仿射配准、线段与线宽差异](skills/agent-creator-mac/references/pdf-overlay.md) | `ac-tools pdf-overlay 改前.pdf 改后.pdf controls.json 图纸对比 --reference-page 1 --generated-page 1` |
| `ac-tools img-compare` / [compare.py](skills/agent-creator-mac/blender-workbench/scripts/compare.py) | [掩码、轮廓、质心、连通域与孔洞](skills/agent-creator-mac/blender-workbench/references/inspection.md) | `ac-tools img-compare --reference 原图.png --candidate 渲染.png --spec spec.json --align bbox --out 轮廓对比` |
| `ac-tools dxf-qa` / [dxf_qa.py](skills/agent-creator-mac/scripts/dxf_qa.py) | 纯 Rust 流式 DXF 解析（零 `ezdxf`）：`check` **4.5 ms（37.9x）** / `diff` **6.9 ms（30.8x）** | `ac-tools dxf-qa check delivery.dxf --rules rules.json` |
| `ac-tools dxf-to-dwg` / [dxf_to_dwg.py](skills/agent-creator-mac/scripts/dxf_to_dwg.py) | 原生 Rust 封装 macOS `AcCoreConsole`，纯 ASCII 隔离 + `/readonly` 回读 + 进程组超时清理 | `ac-tools dxf-to-dwg input.dxf output.dwg --version 2018` |
| `ac-tools psd-audit` / [psd_audit.py](skills/agent-creator-mac/scripts/psd_audit.py) | Rust 校验 PSD 与 PSB 的图层、可见文字和合成图数据。RLE 按行校验，ZIP 分块解码，无需 `psd-tools` | `ac-tools psd-audit board.psd --expected-text labels.txt --json` |
| `ac-tools delivery-version` / [delivery_version.py](skills/agent-creator-mac/scripts/delivery_version.py) | ARMv8 硬件加速并行 SHA-256（128 MB **16.4 ms / 4.9x**）+ stat 竞态防篡改 + 原子创建 | `ac-tools delivery-version verify review-R2.json` |
| [blender_render.py](skills/agent-creator-mac/scripts/blender_render.py) | Apple Silicon Metal Cycles 无界面导入渲染（Blender 原生 `bpy`），自动同步 `_cameras`/`_lights`/`_sun.json` | `python3 skills/agent-creator-mac/scripts/blender_render.py model.obj --save-blend scene.blend -o out.png` |

---

### 如何判断结果是否完整

- CAD 查询与预览分别检查 `incomplete` 和 `warnings`。若触及安全上限，按受影响块分区核实或用 `drawing_run`、原生 CAD 补查。
- SketchUp 检索按 `next_cursor` 续查，参见[分页和深层导出](skills/agent-creator-mac/references/sketchup-mcp.md#大模型检索与导出)。
- PSD 默认把 3 个组、8 个非组图层作为提示值。明确要求该下限时使用 `--strict-structure` 或 MCP 的 `strict_structure: true`。正式展板仍需独立文字清单和逐板重开，见[终稿复核](skills/agent-creator-mac/references/photoshop-mcp.md#终稿复核)。

## 典型使用示例

1. **大型 SketchUp 建筑改版与多视角审核**
   > 用 `agent-creator-mac` 检查当前 SketchUp 模型的结构树与“星空顶”相关场景，定位吊顶构件后调整材质并开启日照，用 `capture_views` 一次拍出 4 个对比视角，跑 `check_model` 和 `skp_audit.py` 后另存 SKP 2021 兼容版。
2. **同一方案的多视角渲染**
   > 从定稿 SKP 出五张不同视角的效果图，后续还要换两轮立面材料。保持模型几何、相机和光照一致，选择便于重复出图的方法。
3. **AutoCAD 国标施工图绘制与原生出图**
   > 用 `agent-creator-mac` 通过原生桌面桥接在 AutoCAD 新建公制空白图，按 GB/T 规范绘制双视图与剖视后壁轮廓，保存 DWG、打印黑白 PDF 并完成 L1–L4 校验。
4. **已定稿模板的展板修订**
   > 用 `agent-creator-mac` 统一三张展板的图例字号。先在副本验证样板，再批量调整，逐板检查断行和遮挡。其他位置保持不变，交付可编辑分层 PSD 并通过文字清单复核。

---

## Windows x64 支持（`skills/agent-creator-win/`）

本仓库现已并列提供原生 **Windows 10/11 x64** 适配版本 [`skills/agent-creator-win/`](skills/agent-creator-win/README.md)（零改动原 `skills/agent-creator-mac/` 目录），同样覆盖 4 个原生 Rust 引擎与多客户端一键安装：

- **4 个原生 Windows `.exe` 引擎**：`ac-tools.exe`、`cad-dxf-rs.exe`、`photoshop-mcp-rs.exe`、`sketchup-mcp-rs.exe`（独立工作区 [`skills/agent-creator-win/Cargo.toml`](skills/agent-creator-win/Cargo.toml)，不干扰 macOS 构建）。
- **Windows 原生桌面桥接**：
  - **AutoCAD / ZWCAD**：`accoreconsole.exe`（UTF-16LE 自动解码）+ `mcp/autocad/win_com_bridge.py`（动态 COM 桥 + Win32 `PrintWindow` 免抢焦点窗口截屏 + 脱离进程自动拉起）。
  - **SketchUp**：无头引擎运行期动态加载本机 `SketchUpAPI.dll`；桌面桥隔离安装为 `ac_su_mcp.rb` + `ac_su_mcp.rbz`（默认端口 `9879`，通过 `AC_SKETCHUP_MCP_PORT` 覆盖，与既有 `9876`/`9877` 插件零冲突）；Windows Node `vm` + Win32 Job Object 计算引擎。
  - **Photoshop**：零 Node 原生 COM 后端 `mcp/photoshop/win_ps_com_mcp.py`（`Photoshop.Application.DoJavaScript`）+ Rust 视觉反馈闭环与离线 `photoshop_audit_psd`。
  - **Blender**：`blender_render.py` 自动启用 NVIDIA **OptiX → CUDA → CPU** Cycles，兼容 Blender 4.5 LTS（`BLENDER_EEVEE_NEXT`）与 5.x。
- **Windows 快速构建与多客户端同步**（PowerShell 5.1+）：
  ```powershell
  # 1. 运行全工作区 Rust 测试并编译安装 4 个 .exe 到 %USERPROFILE%\.local\bin\
  powershell -NoProfile -ExecutionPolicy Bypass -File .\build_all.ps1

  # 2. 预演并安装到 Antigravity / Codex / Claude Code / Gemini CLI / Hermes
  powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -DryRun -Client antigravity
  powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Client antigravity
  ```
  完整 Windows 配置与 MCP 注册指引见 [skills/agent-creator-win/README.md](skills/agent-creator-win/README.md) 与 [client-setup.md](skills/agent-creator-win/references/client-setup.md)。

---

## 仓库结构

```text
agent-creator-all/
├── install.sh                               # macOS 多客户端安装/同步/迁移器（自动备份，保留运行依赖）
├── install.ps1                              # Windows 多客户端安装/同步器（PowerShell 5.1+，自动备份与二进制检查）
├── build_all.ps1                            # Windows 一键测试、编译并安装全部 4 个原生 Rust .exe
├── README.md
├── LICENSE                                  # MIT
├── skills/
│   ├── agent-creator-mac/                   # macOS Apple Silicon 原生技能套件（原目录保持不变）
│   │   ├── SKILL.md                         # 主入口：任务范围、工具选择、验收与汇报
│   │   ├── agents/openai.yaml               # 客户端元数据与默认提示
│   │   ├── rust/                            # build_all.sh / ac-tools / cad-dxf-rs / photoshop-mcp-rs
│   │   ├── mcp/                             # autocad (CRX) / sketchup (SketchUpAPI.framework) / photoshop
│   │   ├── scripts/                         # Rust 分发兼容层与 blender_render（Metal Cycles）
│   │   ├── architecture-ppt-design/         # 建筑方案汇报 PPTX 与客户水印 PDF 子技能
│   │   ├── blender-skills/                  # 内置 EL4CTEO/blender-skills v2.0.0（32 项子技能 + 45 后台工具）
│   │   ├── blender-workbench/               # 实物照片复刻、特征点与局部径向剖面复核
│   │   ├── blender-reference-scene/         # 建筑/室内照片空间复刻与净距核对
│   │   ├── blender-library/                 # 12 篇建筑/室内 Blender 可视化指南
│   │   └── references/                      # 14 份专项工程与验收参考手册
│   └── agent-creator-win/                   # Windows x64 原生技能套件（独立 Cargo.toml 工作区 + COM/Ruby/OptiX 桥接）
│       ├── README.md / SKILL.md / Cargo.toml
│       ├── rust/                            # win_fs.rs / pipe_io.rs / console_io.rs / ac-tools / cad-dxf-rs / photoshop-mcp-rs
│       ├── mcp/                             # autocad (win_com_bridge.py) / sketchup (SketchUpAPI.dll + ac_su_mcp 9879) / photoshop (win_ps_com_mcp.py)
│       ├── scripts/                         # Windows 兼容包装脚本与 blender_render.py (OptiX/CUDA Cycles)
│       └── references/                      # Windows 多客户端安装、编译与零冲突 MCP 配置手册
└── tests/                                   # 全套自动化单元与集成测试（AutoCAD / SketchUp / SKP / DXF / PSD / Blender / 安装器）
```

---

## 测试与许可说明

运行全套自动化测试（无需人工交互，覆盖 Rust 单测、安装迁移、AutoCAD MCP、SketchUp 双引擎、SKP/DXF/PSD 审计、Photoshop 视觉层与交付校验）：

```bash
CARGO_BUILD_JOBS=2 python3 -B -m unittest discover -s tests -v
```

安装了 Cargo 后，该命令按当前检出构建并测试四个 Rust 工程，使用锁定依赖。离线测试可设置 `CARGO_NET_OFFLINE=true`。检查每个跳过项，模拟桥接不代表真实桌面已验收。详见[测试说明](tests/smoke-test.md)。

- 本仓库基于 **[MIT License](LICENSE)** 开源，针对 macOS Apple Silicon 与本地 Rust 工具链深度定制（需安装 Cargo/Rust 本地编译）。
- **宿主软件与第三方 SDK 声明**：本仓库**不包含**任何 Trimble、Autodesk 或 Adobe 的专有 SDK、头文件或预编译二进制。无头 SketchUp 引擎仅在运行期动态加载用户本机合法安装的 `SketchUpAPI.framework`，AutoCAD CRX 桌面桥仅在用户本机编译期链接其已安装的 AutoCAD for Mac 框架。
- 致谢与上游开源组件：
  - AutoCAD MCP 基于 [id0o0bi/autocad-mcp](https://github.com/id0o0bi/autocad-mcp)（MIT）深度重构为 macOS 三引擎 + 原生 CRX 桌面桥；
  - SketchUp 桌面实时桥与随附插件/漫游资产基于 [2ez4gcx/sketchup-mcp](https://github.com/2ez4gcx/sketchup-mcp)（MIT）与 [three.js](skills/agent-creator-mac/mcp/sketchup/assets/webwalk/LICENSES.txt)（MIT），无头引擎动态调用本机已安装的 Trimble `SketchUpAPI.framework`；
  - Blender 子技能与参考库沿用 [EL4CTEO/blender-skills v2.0.0](https://github.com/EL4CTEO/blender-skills/releases/tag/v2.0.0)（MIT）、[arjun988/blender-skills](https://github.com/arjun988/blender-skills)（MIT）与 [1Pio/blender-workbench](https://github.com/1Pio/blender-workbench)（MIT）。
- 冒烟测试记录见 [tests/smoke-test.md](tests/smoke-test.md)。
