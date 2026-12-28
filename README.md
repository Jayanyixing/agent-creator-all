<div align="center">

# Agent-creator-mac

**面向 macOS 建筑、室内与工程全流程的多客户端 Agent 技能套件**

打通 **AutoCAD · SketchUp · Blender · 建筑分析图 · 方案 PPT · Photoshop 展板** 的一体化工程闭环，内置 GB/T 国标规范、L1–L4 分级验收与自动化交付校验。

[![macOS](https://img.shields.io/badge/macOS-Apple%20Silicon-000000?logo=apple)](https://github.com/Jayanyixing/agent-creator-mac)
[![Clients](https://img.shields.io/badge/Clients-Codex%20%7C%20Antigravity%20%7C%20Claude%20Code%20%7C%20Gemini%20CLI%20%7C%20Hermes-2563EB)](#快速安装与同步)
[![MCP](https://img.shields.io/badge/MCP-AutoCAD%20%7C%20SketchUp%20%7C%20Blender%20%7C%20Photoshop-059669)](#四大-mcp-引擎矩阵)
[![License: MIT](https://img.shields.io/badge/License-MIT-F59E0B)](LICENSE)

[核心能力](#四大-mcp-引擎矩阵) · [工作流路由](#任务路由速查) · [快速安装](#快速安装与同步) · [MCP 配置](#mcp-组件启用指南) · [交付与验收](#自动化验收与交付工具) · [仓库结构](#仓库结构)

</div>

---

## 为什么做这个技能？

建筑、室内与机械设计工作往往横跨多个专业桌面软件：从 CAD 底图与施工图、SketchUp 方案建模、Blender 光影渲染，到方案汇报 PPT 和 Photoshop 竞赛展板。普通 Agent 往往只能零散执行单步命令，容易出现**单位错乱、覆盖原文件、盲写盲改、反面穿模、栅格化文字、图纸与模型脱节**等问题。

`agent-creator-mac` 把 macOS 上的原生软件桥接、跨软件单位交接、视觉自检闭环和国标验收门禁收口成一个统一技能，兼容 **Codex、Google Antigravity、Claude Code、Gemini CLI、Hermes** 五大客户端：

- **先读再改，边做边看**：Photoshop 逐区回图与 1:1 局部裁图、SketchUp 单次调用批量多视角审图（`capture_views`）、AutoCAD 白纸矢量预览（`drawing_preview` / `autocad_live_snapshot`）、Blender 轮廓/局部剖面/双机位复核。
- **跨软件同源一致**：统一管理 `DXF/DWG → SketchUp → Blender → PPT / PSD` 的单位、原点、大坐标归零、材质烘焙与日光角度同步（`_sun.json`）。
- **硬性 L1–L4 验收门禁**：所有交付物均有独立落盘审计脚本（`dxf_qa.py`、`skp_audit.py`、`psd_audit.py`、`delivery_version.py`、`blender-asset-qa`），未执行的检查绝不写成通过。

---

## 四大 MCP 引擎矩阵

| 软件域 | 注册名 | 技能内置组件 | 核心能力亮点 | 专项指南 |
| :--- | :--- | :--- | :--- | :--- |
| **AutoCAD / DXF** | `cad-dxf` | [mcp/autocad/](skills/agent-creator-mac/mcp/autocad/)（13 工具） | **三引擎合一**：`ezdxf` 超时隔离子进程 + macOS 原生 `AcCoreConsole` 无界面转存回读 + 原生 ARM64 `AcMcpBridge.bundle` 实时桌面桥接（免抢焦点、单步 `Cmd+Z` 撤销组、无损选区） | [headless-dxf.md](skills/agent-creator-mac/references/headless-dxf.md) |
| **SketchUp** | `sketchup` | [mcp/sketchup/](skills/agent-creator-mac/mcp/sketchup/)（零依赖增强层） | 代理上游 `2ez4gcx/sketchup-mcp` v1.10.0+（本机 token 鉴权、房间建模、室内算量、CAD 图块、Web 漫游），**新增 12 项高频建筑工具**：结构树巡检、NFC 实体检索、百场景过滤与无动画切换、自由相机/局部聚焦、标签独显、日照时刻与太阳角读写、**批量多视角 JPEG/PNG 截屏（`capture_views`）**、贴图/子面材质清理、反面修复与无弹窗导 CAD，并增强旧版 SKP 保存与 `_sun.json` 日光导出 | [sketchup-mcp.md](skills/agent-creator-mac/references/sketchup-mcp.md) |
| **Blender 5.2/5.3** | `blender` / `blender_lab` | [scripts/blender_render.py](skills/agent-creator-mac/scripts/blender_render.py) + 32 项子技能 + 12 篇建筑可视化指南 | Apple Silicon **Metal Cycles** 后台渲染、自动同步 SketchUp 相机/灯光/`_sun.json` 日光、sRGB→线性色值与玻璃 Thin Wall 修补；内置 `blender-skills` v2.0.0、`blender-workbench` 实物剖面复核与 `blender-reference-scene` 空间尺寸复刻 | [blender-render.md](skills/agent-creator-mac/references/blender-render.md) |
| **Photoshop** | `photoshop` | [mcp/photoshop/](skills/agent-creator-mac/mcp/photoshop/)（画布反馈层） | 锁定 `@alisaitteke/photoshop-mcp` 1.7.38 封装 `visual.mjs`，编辑后自动返回整板预览、1:1 局部原尺寸裁图与前后对比，强制交付真实分组与可编辑文字的分层 PSD | [photoshop-mcp.md](skills/agent-creator-mac/references/photoshop-mcp.md) |

> **端口约定防冲突**：SketchUp 桥使用 `127.0.0.1:9876`，Blender 桌面桥使用 `9877`，可选 Blender Lab 隔离会话使用 `9878`；AutoCAD 实时桥使用本地 Unix Domain Socket。

---

## 任务路由速查

| 任务场景 | 首选路线 | 验收门禁 / 指南 |
| :--- | :--- | :--- |
| 2D DXF 新建、查询、批量改图、白纸预览 | `cad-dxf` 无界面引擎（`drawing_*`） | [dxf-qa.md](skills/agent-creator-mac/references/dxf-qa.md) · [gb-drafting-standards.md](skills/agent-creator-mac/references/gb-drafting-standards.md) |
| 原生 DWG 保留布局/外参改图、读选区、打印 PDF | `cad-dxf` 桌面桥（`autocad_live_*` + `AcMcpBridge.bundle`） | [autocad-operations.md](skills/agent-creator-mac/references/autocad-operations.md) · L1–L4 门禁 |
| 规则 DXF ↔ DWG 批量互转、无界面 AutoLISP | `autocad_convert` / [dxf_to_dwg.py](skills/agent-creator-mac/scripts/dxf_to_dwg.py) | 只读回读比对单位、布局与实体数 |
| SketchUp 方案建模、建筑改版、分析图、算量与 SKP 交付 | `sketchup`（上游 v1.10+ + `mcp/sketchup/enhanced.mjs`） | `check_model` + [skp_audit.py](skills/agent-creator-mac/scripts/skp_audit.py) + `capture_views` |
| 建筑/室内效果图与渲染图（**默认**，未指定 Blender 时） | 当前宿主 Agent 原生生图/图生图能力（如 Antigravity 自带 **Nano Banana**）+ SketchUp 定稿机位底图 | 与原 SKP 机位底图逐项比对体量/门窗/透视，严禁改形 · [pipeline-handoff.md](skills/agent-creator-mac/references/pipeline-handoff.md#sketchup--渲染图默认原生生图-vs-blender) |
| SKP → Blender 导入、Metal Cycles 物理渲染、资产与复刻（指定 Blender 时） | [blender_render.py](skills/agent-creator-mac/scripts/blender_render.py) + `blender-core` / `blender-workbench` | [blender-asset-qa](skills/agent-creator-mac/blender-skills/blender-asset-qa/SKILL.md) · [interchange-qa](skills/agent-creator-mac/blender-skills/blender-interchange-qa/SKILL.md) |
| 十大建筑分析图（区位/基地/场地/交通/理念/体块/功能/流线/日照/通风采光） | CAD 底图 + SketchUp 固定相机/阴影序列 + Blender / PS | [SKILL.md#建筑分析图制作规范](skills/agent-creator-mac/SKILL.md#建筑分析图制作规范) |
| 建筑方案汇报 PPTX、保版局改、带水印客户 PDF | `architecture-ppt-design` 子技能 | [architecture-ppt-design/SKILL.md](skills/agent-creator-mac/architecture-ppt-design/SKILL.md) |
| 建筑/室内竞赛与汇报展板（分层 PSD） | `photoshop`（`mcp/photoshop/visual.mjs`） | [psd_audit.py](skills/agent-creator-mac/scripts/psd_audit.py) `--expected-text` 清零 `FAIL` |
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

完整的多客户端（Codex / Antigravity / Claude Code / Gemini CLI / Hermes）注册命令与 JSON 片段见 **[客户端配置指南](skills/agent-creator-mac/references/client-setup.md)**。各核心 MCP 的初始化如下：

### 1. SketchUp MCP（上游 v1.10.0+ 搭配内置零依赖增强层）

1. 从 [2ez4gcx/sketchup-mcp Releases](https://github.com/2ez4gcx/sketchup-mcp/releases) 下载 `.mcpb` 并解包至 `~/.local/share/sketchup-mcp/`；
2. 将同版 `su_mcp.rb` 与 `su_mcp/main.rb` 装入 SketchUp 插件目录（或首次连接后调用 `install_sketchup_bridge`）并重启 SketchUp；
3. 将客户端的 `sketchup` MCP 指向 `$skill_dir/mcp/sketchup/enhanced.mjs`（**无需 `npm install`**，自动读取 `~/.local/share/sketchup-mcp/server/index.mjs`，设 `SKETCHUP_MCP_TIMEOUT=600`；设 `SKETCHUP_MCP_ENHANCED=0` 可随时回退上游原版）。

```bash
# 运行内置增强层协议测试（无需启动 SketchUp）
node --test "<skill_dir>/mcp/sketchup/enhanced.test.mjs"
```

### 2. AutoCAD 三引擎 MCP 与原生桌面桥接（`cad-dxf`）

```bash
cd "<skill_dir>/mcp/autocad"
uv venv --python 3.12
uv pip install --python .venv/bin/python -r requirements.txt

# 编译并安装原生 ARM64 ObjectARX/CRX 插件（随 AutoCAD for Mac 自动加载）
./bridge/build_and_install.sh
```

### 3. Photoshop 视觉反馈 MCP（`photoshop`）

```bash
cd "<skill_dir>/mcp/photoshop"
npm ci --omit=dev --omit=optional --ignore-scripts
node --test feedback.test.mjs
```

将客户端的 `photoshop` 入口指向 `$skill_dir/mcp/photoshop/visual.mjs`（设 `PSMCP_VISUAL=0` 可回退原版）。

### 4. Blender 后台渲染与可选 Live MCP

- 后台 Metal Cycles 渲染无需配置 MCP，直接运行 `scripts/blender_render.py`（已在 Blender 5.3.0 Apple Silicon 实测）；
- 需要桌面实时联动时按 [blender-mcp.md](skills/agent-creator-mac/references/blender-mcp.md) 注册 `blender`（端口 `9877`）及可选 `blender_lab`（端口 `9878`）。

---

## 自动化验收与交付工具

所有验收脚本均输出机器可读 JSON 与明确退出码（`0` 通过 / `1` 失败 / `2` 环境或输入错误）：

| 脚本 | 用途 | 示例命令 |
| :--- | :--- | :--- |
| [skp_audit.py](skills/agent-creator-mac/scripts/skp_audit.py) | 零依赖审计 `.skp` 文件头、精确版本、2021+ ZIP 容器完整性、`model.dat`、内嵌材质/贴图与缩略图提取 | `python3 skills/agent-creator-mac/scripts/skp_audit.py model.skp --expected-version 2021+ --require-thumbnail` |
| [dxf_qa.py](skills/agent-creator-mac/scripts/dxf_qa.py) | 按批准坐标规则校验单份 DXF（`check`）或核对改图允许范围（`diff`） | `python3 skills/agent-creator-mac/scripts/dxf_qa.py check delivery.dxf --rules rules.json` |
| [dxf_to_dwg.py](skills/agent-creator-mac/scripts/dxf_to_dwg.py) | macOS `AcCoreConsole` 无界面 DXF → DWG 转存，只读重开校验单位/布局/实体数一致才原子替换 | `python3 skills/agent-creator-mac/scripts/dxf_to_dwg.py input.dxf output.dwg --version 2018` |
| [psd_audit.py](skills/agent-creator-mac/scripts/psd_audit.py) | 审计展板 PSD 真实分组、独立可编辑文字图层，并按每板文字清单清零 `FAIL` | `uv run --with psd-tools python skills/agent-creator-mac/scripts/psd_audit.py board.psd --expected-text labels.txt` |
| [delivery_version.py](skills/agent-creator-mac/scripts/delivery_version.py) | 绑定正式交付件（DWG/DXF/SKP/PDF/PSD）的 SHA-256、页码与核对项，交付前一键防串版 | `python3 skills/agent-creator-mac/scripts/delivery_version.py verify review-R2.json` |
| [blender_render.py](skills/agent-creator-mac/scripts/blender_render.py) | Apple Silicon Metal Cycles 无界面导入渲染，自动读取 `_cameras.json` / `_lights.json` / `_sun.json` | `python3 skills/agent-creator-mac/scripts/blender_render.py model.obj --save-blend scene.blend -o out.png` |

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
│   ├── mcp/
│   │   ├── autocad/                         # macOS 三引擎 AutoCAD MCP + ARM64 CRX 桌面桥源码
│   │   ├── sketchup/                        # 零依赖 SketchUp MCP 增强包装（enhanced.mjs / ruby_ops.mjs / 单测）
│   │   └── photoshop/                       # 画布自动反馈包装（visual.mjs / feedback.mjs / camera.mjs / 单测）
│   ├── scripts/                             # skp_audit / dxf_qa / dxf_to_dwg / psd_audit / delivery_version / blender_render 等
│   ├── architecture-ppt-design/             # 建筑方案汇报 PPTX 与客户水印 PDF 子技能
│   ├── blender-skills/                      # 内置 EL4CTEO/blender-skills v2.0.0（32 项子技能 + 45 后台工具）
│   ├── blender-workbench/                   # 实物照片复刻、特征点与局部径向剖面复核
│   ├── blender-reference-scene/             # 建筑/室内照片空间复刻与净距核对
│   ├── blender-library/                     # 12 篇建筑/室内 Blender 可视化指南
│   └── references/                          # 14 份专项工程与验收参考手册（GB/T、CAD、SU、Blender、PS、交接、客户端）
└── tests/                                   # 全套自动化单元与集成测试（AutoCAD / SketchUp / SKP / DXF / PSD / Blender / 安装器）
```

---

## 测试与许可证

运行全套自动化测试（无需人工交互，覆盖安装迁移、AutoCAD MCP、SketchUp 增强层、SKP/DXF/PSD 审计、Photoshop 视觉层与交付校验）：

```bash
python3 -m unittest discover -s tests -v
```

- 本项目采用 [MIT](LICENSE) 许可证开源。
- 致谢与上游组件：
  - AutoCAD MCP 基于 [id0o0bi/autocad-mcp](https://github.com/id0o0bi/autocad-mcp)（MIT）深度重构为 macOS 三引擎 + 原生 CRX 桌面桥；
  - SketchUp MCP 增强层对接 [2ez4gcx/sketchup-mcp](https://github.com/2ez4gcx/sketchup-mcp)（MIT）；
  - Blender 子技能与参考库沿用 [EL4CTEO/blender-skills v2.0.0](https://github.com/EL4CTEO/blender-skills/releases/tag/v2.0.0)（MIT）、[arjun988/blender-skills](https://github.com/arjun988/blender-skills)（MIT）与 [1Pio/blender-workbench](https://github.com/1Pio/blender-workbench)（MIT）。
- 冒烟测试记录见 [tests/smoke-test.md](tests/smoke-test.md)。
