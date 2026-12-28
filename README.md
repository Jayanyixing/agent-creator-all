<div align="center">

# Agent-creator-mac

**面向 macOS 建筑、室内与工程全流程的多客户端 Agent 技能套件**

打通 **AutoCAD · SketchUp · Blender · 建筑分析图 · 方案 PPT · Photoshop 展板** 的一体化工程闭环，内置 GB/T 国标规范、L1–L4 分级验收与自动化交付校验。

[![macOS](https://img.shields.io/badge/macOS-Apple%20Silicon-000000?logo=apple)](https://github.com/Jayanyixing/agent-creator-mac)
[![Rust](https://img.shields.io/badge/Core%20Engines-4%20Native%20Rust%20Binaries-DEA584?logo=rust)](#四大-mcp-引擎矩阵)
[![Clients](https://img.shields.io/badge/Clients-Codex%20%7C%20Antigravity%20%7C%20Claude%20Code%20%7C%20Gemini%20CLI%20%7C%20Hermes-2563EB)](#快速安装与同步)
[![Visibility](https://img.shields.io/badge/Repository-Private-DC2626)](#测试与许可说明)

[核心能力](#四大-mcp-引擎矩阵) · [工作流路由](#任务路由速查) · [快速安装](#快速安装与同步) · [MCP 配置](#mcp-组件启用指南) · [交付与验收](#自动化验收与交付工具) · [仓库结构](#仓库结构)

</div>

---

## 为什么做这个技能？

建筑、室内与机械设计工作往往横跨多个专业桌面软件：从 CAD 底图与施工图、SketchUp 方案建模、Blender 光影渲染，到方案汇报 PPT 和 Photoshop 竞赛展板。普通 Agent 往往只能零散执行单步命令，容易出现**单位错乱、覆盖原文件、盲写盲改、反面穿模、栅格化文字、图纸与模型脱节**等问题。

`agent-creator-mac` 把 macOS 上的原生软件桥接、跨软件单位交接、视觉自检闭环和国标验收门禁收口成一个统一技能，兼容 **Codex、Google Antigravity、Claude Code、Gemini CLI、Hermes** 五大客户端：

- **先读再改，边做边看**：Photoshop 逐区回图与 1:1 局部裁图、SketchUp 单次调用批量多视角审图（`capture_views`）、AutoCAD 白纸矢量预览（`drawing_preview` / `autocad_live_snapshot`）、Blender 轮廓/局部剖面/双机位复核。
- **跨软件同源一致**：统一管理 `DXF/DWG → SketchUp → Blender → PPT / PSD` 的单位、原点、大坐标归零、材质烘焙与日光角度同步（`_sun.json`）。
- **全栈原生 Rust 引擎矩阵**：4 个 ARM64 原生二进制（`sketchup-mcp-rs`、`cad-dxf-rs`、`photoshop-mcp-rs`、`ac-tools`，一键构建 `skills/agent-creator-mac/rust/build_all.sh`）取代冷启动慢、依赖重的脚本/代理，实测提速 **5x–82x**；各宿主内嵌运行时（Blender `bpy`、AutoCAD `AcMcpBridge.cpp` CRX 插件、PPTX `python-pptx` 及 `drawing_run` 懒加载 `ezdxf` Worker）仍保留在对应宿主原生环境中。
- **硬性 L1–L4 验收门禁**：所有交付物均有原生 Rust 加速的独立落盘审计（`ac-tools` / `sketchup-mcp-rs audit --verify-sdk` / `photoshop_audit_psd` 及同名 Python 兼容入口 `dxf_qa.py`、`skp_audit.py`、`psd_audit.py`、`delivery_version.py`、`blender-asset-qa`），未执行的检查绝不写成通过。

---

## 四大 MCP 引擎矩阵

| 软件域 | 注册名 | 技能内置组件 | 核心能力亮点与实测性能 | 专项指南 |
| :--- | :--- | :--- | :--- | :--- |
| **AutoCAD / DXF** | `cad-dxf` | [rust/cad-dxf-rs/](skills/agent-creator-mac/rust/cad-dxf-rs/) + [mcp/autocad/](skills/agent-creator-mac/mcp/autocad/)（原生 Rust `cad-dxf-rs`，13 工具） | **Rust 三引擎合一**：① 纯 Rust DXF 解析与白纸 PNG/SVG 矢量渲染（1,191 图元建筑图 `summary` **3.9 ms / 62.7x**、`preview` 2400×1800 PNG **28.5 ms / 32.7x**、SVG **6.4 ms**）+ 懒加载 `ezdxf` 隔离子进程（`drawing_run`）；② macOS 原生 `AcCoreConsole` 无界面转存回读；③ 原生 Unix Socket 直连 ARM64 `AcMcpBridge.bundle` 桌面桥（免抢焦点、单步 `Cmd+Z` 撤销组、无损选区） | [headless-dxf.md](skills/agent-creator-mac/references/headless-dxf.md) |
| **SketchUp** | `sketchup` | [mcp/sketchup/](skills/agent-creator-mac/mcp/sketchup/)（原生 Rust `sketchup-mcp-rs v2.0.0`，60 工具） | **无头 + 桌面双引擎合一**：① **无头 Rust FFI 引擎**（8 工具，动态 `dlopen` 本机 `SketchUpAPI.framework` + 热缓存，534 万面模型场景查询 **0.4 ms** / 结构树 **0.2 ms**）：严格只读盘点、容器 + `--verify-sdk` SDK 可读性双校验、全帧 PNG 缩略图解码与防别名覆盖、事务性备份/回滚发布 OBJ/MTL/贴图/相机/灯光/`_sun.json`、统一别名旧版转存与回读；② **桌面实时引擎**（懒加载上游 v1.10.0+ 40 工具 + 12 项增强建筑工具，含真实图像解码校验的 `capture_views`、暂存原子发布的 `export_for_render`、断线自愈与防双撤销保护） | [sketchup-mcp.md](skills/agent-creator-mac/references/sketchup-mcp.md) |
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
| SketchUp 桌面方案建模、建筑改版、分析图、算量与 SKP 交付 | `sketchup` 桌面实时引擎（`sketchup-mcp-rs` + 上游 v1.10+） | `check_model` + `skp_headless_info` / `sketchup-mcp-rs audit` + `capture_views` |
| 建筑/室内效果图与渲染图（**默认**，未指定 Blender 时） | 当前宿主 Agent 原生生图/图生图能力（如 Antigravity 自带 **Nano Banana**）+ SketchUp 定稿机位底图 | 与原 SKP 机位底图逐项比对体量/门窗/透视，严禁改形 · [pipeline-handoff.md](skills/agent-creator-mac/references/pipeline-handoff.md#sketchup--渲染图默认原生生图-vs-blender) |
| SKP → Blender 导入、Metal Cycles 物理渲染、资产与复刻（指定 Blender 时） | [blender_render.py](skills/agent-creator-mac/scripts/blender_render.py) + `blender-core` / `blender-workbench` | [blender-asset-qa](skills/agent-creator-mac/blender-skills/blender-asset-qa/SKILL.md) · [interchange-qa](skills/agent-creator-mac/blender-skills/blender-interchange-qa/SKILL.md) |
| 十大建筑分析图（区位/基地/场地/交通/理念/体块/功能/流线/日照/通风采光） | CAD 底图 + SketchUp 固定相机/阴影序列 + Blender / PS | [SKILL.md#建筑分析图制作规范](skills/agent-creator-mac/SKILL.md#建筑分析图制作规范) |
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
2. **启用桌面实时建模工具（可选，上游 v1.10.0+）**：将 [2ez4gcx/sketchup-mcp](https://github.com/2ez4gcx/sketchup-mcp/releases) 解包至 `~/.local/share/sketchup-mcp/` 并装入 `su_mcp.rb` / `su_mcp/main.rb` 后重启 SketchUp；
3. 将客户端的 `sketchup` MCP `command` 指向 `~/.local/bin/sketchup-mcp-rs`，配置 `SKETCHUP_MCP_TIMEOUT=600` 与 `SKETCHUP_MCP_UPSTREAM=~/.local/share/sketchup-mcp/server/index.mjs`（设 `SKETCHUP_MCP_ENHANCED=0` 可回退上游原版）。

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

所有 CLI 验收脚本现均自动分发至原生 Rust 二进制（`ac-tools` / `sketchup-mcp-rs`），输出机器可读 JSON 与统一退出码（`0` 通过 / `1` 失败 / `2` 环境或输入错误）：

| 工具 / Python 兼容入口 | 原生 Rust 引擎与实测提速 | 示例命令 |
| :--- | :--- | :--- |
| `sketchup-mcp-rs` / [skp_audit.py](skills/agent-creator-mac/scripts/skp_audit.py) | 原生 Rust 容器 + PNG 全帧解码 + `--verify-sdk`（`SketchUpAPI.framework` 可读性验证） | `sketchup-mcp-rs audit model.skp --expected-version 2021+ --require-thumbnail --verify-sdk` |
| `ac-tools dxf-qa` / [dxf_qa.py](skills/agent-creator-mac/scripts/dxf_qa.py) | 纯 Rust 流式 DXF 解析（零 `ezdxf`）：`check` **4.5 ms（37.9x）** / `diff` **6.9 ms（30.8x）** | `ac-tools dxf-qa check delivery.dxf --rules rules.json` |
| `ac-tools dxf-to-dwg` / [dxf_to_dwg.py](skills/agent-creator-mac/scripts/dxf_to_dwg.py) | 原生 Rust 封装 macOS `AcCoreConsole`，纯 ASCII 隔离 + `/readonly` 回读 + 进程组超时清理 | `ac-tools dxf-to-dwg input.dxf output.dwg --version 2018` |
| `ac-tools psd-audit` / [psd_audit.py](skills/agent-creator-mac/scripts/psd_audit.py) | 纯 Rust PSD v1/PSB v2 跳过像素直读（零 `psd-tools`）：103–126 MB 展板 **3.5–4.3 ms（57–82x）**；500 MB **3.0 ms** | `ac-tools psd-audit board.psd --expected-text labels.txt --json` |
| `ac-tools delivery-version` / [delivery_version.py](skills/agent-creator-mac/scripts/delivery_version.py) | ARMv8 硬件加速并行 SHA-256（128 MB **16.4 ms / 4.9x**）+ stat 竞态防篡改 + 原子创建 | `ac-tools delivery-version verify review-R2.json` |
| [blender_render.py](skills/agent-creator-mac/scripts/blender_render.py) | Apple Silicon Metal Cycles 无界面导入渲染（Blender 原生 `bpy`），自动同步 `_cameras`/`_lights`/`_sun.json` | `python3 skills/agent-creator-mac/scripts/blender_render.py model.obj --save-blend scene.blend -o out.png` |

---

## 典型使用示例

1. **大型 SketchUp 建筑改版与多视角审核**
   > 用 `agent-creator-mac` 检查当前 SketchUp 模型的结构树与“星空顶”相关场景，定位吊顶构件后调整材质并开启日照，用 `capture_views` 一次拍出 4 个对比视角，跑 `check_model` 和 `skp_audit.py` 后另存 SKP 2021 兼容版。
2. **SketchUp 定稿机位 → 原生生图渲染（默认） / Blender 渲染（指定时）**
   > 未指定 Blender 时，用 `agent-creator-mac` 从 SketchUp `capture_views` 导出定稿机位底图，直接调用当前客户端原生生图能力（如 Antigravity 的 Nano Banana）渲染效果图并核对几何一致性；明确指定 Blender 时，调用 `export_for_render` 导出 OBJ、相机与 `_sun.json`，用 `blender_render.py` 启用 Apple Silicon Metal GPU 对齐日光出图。
3. **AutoCAD 国标施工图绘制与原生出图**
   > 用 `agent-creator-mac` 通过原生桌面桥接在 AutoCAD 新建公制空白图，按 GB/T 规范绘制双视图与剖视后壁轮廓，保存 DWG、打印黑白 PDF 并完成 L1–L4 校验。
4. **竞赛展板分层 PSD 逐区排版**
   > 用 `agent-creator-mac` 用 Photoshop MCP 逐区排布 A1 展板，每完成一个区域看回图与 1:1 局部裁图并修偏差，最终交付可编辑分层 PSD 并通过 `psd_audit.py` 校验。

---

## 仓库结构

```text
agent-creator-mac/
├── install.sh                               # 多客户端安装/同步/迁移器（自动备份，保留运行依赖）
├── README.md
├── LICENSE                                  # MIT
├── skills/agent-creator-mac/
│   ├── SKILL.md                             # 主入口：路线路由、开工检查、分析图规范、验收与汇报
│   ├── agents/openai.yaml                   # 客户端元数据与默认提示
│   ├── rust/
│   │   ├── build_all.sh                     # 一键编译并安装全部 4 个原生 Rust 二进制到 ~/.local/bin
│   │   ├── ac-tools/                        # 原生 Rust CLI 验收工具集（psd-audit / dxf-qa / dxf-to-dwg / delivery-version）
│   │   ├── cad-dxf-rs/                      # 原生 Rust AutoCAD & DXF 三引擎 MCP（含纯 Rust DXF 预览渲染）
│   │   └── photoshop-mcp-rs/                # 原生 Rust Photoshop 视觉反馈 MCP + 离线 PSD 审计
│   ├── mcp/
│   │   ├── autocad/                         # 宿主侧 drawings.py Worker + ARM64 CRX 桌面桥源码（AcMcpBridge.cpp）
│   │   ├── sketchup/                        # 原生 Rust 无头 (SketchUpAPI.framework FFI) + 桌面双引擎 MCP 源码与构建脚本
│   │   └── photoshop/                       # 上游 @alisaitteke/photoshop-mcp 依赖与遗留 JS 反馈对照测试
│   ├── scripts/                             # skp_audit / dxf_qa / dxf_to_dwg / psd_audit / delivery_version（Rust 分发兼容层）与 blender_render（bpy）
│   ├── architecture-ppt-design/             # 建筑方案汇报 PPTX 与客户水印 PDF 子技能
│   ├── blender-skills/                      # 内置 EL4CTEO/blender-skills v2.0.0（32 项子技能 + 45 后台工具）
│   ├── blender-workbench/                   # 实物照片复刻、特征点与局部径向剖面复核
│   ├── blender-reference-scene/             # 建筑/室内照片空间复刻与净距核对
│   ├── blender-library/                     # 12 篇建筑/室内 Blender 可视化指南
│   └── references/                          # 14 份专项工程与验收参考手册（GB/T、CAD、SU、Blender、PS、交接、客户端）
└── tests/                                   # 全套自动化单元与集成测试（AutoCAD / SketchUp / SKP / DXF / PSD / Blender / 安装器）
```

---

## 测试与许可说明

运行全套自动化测试（无需人工交互，覆盖 Rust 单测、安装迁移、AutoCAD MCP、SketchUp 双引擎、SKP/DXF/PSD 审计、Photoshop 视觉层与交付校验）：

```bash
python3 -m unittest discover -s tests -v
```

- 本仓库为 **私有（Private / 闭源）工程套件**，针对 macOS Apple Silicon + Rust + 本机 `SketchUpAPI.framework` 深度定制，不做无 Rust 兼容回退。
- 致谢与上游开源组件：
  - AutoCAD MCP 基于 [id0o0bi/autocad-mcp](https://github.com/id0o0bi/autocad-mcp)（MIT）深度重构为 macOS 三引擎 + 原生 CRX 桌面桥；
  - SketchUp 桌面实时桥对接 [2ez4gcx/sketchup-mcp](https://github.com/2ez4gcx/sketchup-mcp)（MIT），无头引擎动态调用本机已安装的 Trimble `SketchUpAPI.framework`；
  - Blender 子技能与参考库沿用 [EL4CTEO/blender-skills v2.0.0](https://github.com/EL4CTEO/blender-skills/releases/tag/v2.0.0)（MIT）、[arjun988/blender-skills](https://github.com/arjun988/blender-skills)（MIT）与 [1Pio/blender-workbench](https://github.com/1Pio/blender-workbench)（MIT）。
- 冒烟测试记录见 [tests/smoke-test.md](tests/smoke-test.md)。
