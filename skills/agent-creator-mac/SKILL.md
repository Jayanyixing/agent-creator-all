---
name: agent-creator-mac
description: 在 macOS 上完成 CAD 制图、SketchUp 建模、建筑分析图制作与复核、Blender 实物与室内复刻、渲染、建筑汇报 PPT 和 Photoshop 展板。用于 DWG/DXF、AutoLISP、SKP、Blender、效果图、项目方案 PPTX 的模板排版、字体与艺术字精修、客户预览 PDF 水印、分层 PSD 和交付验收。内置 GB/T 制图规范、分级验收、图纸回读、Blender 参考图比对、局部剖面和 GLB 回读。
---

# Agent-creator-mac

macOS 上的 CAD、SketchUp、Blender、方案 PPT 与 Photoshop 展板工作流。

`<skill_dir>` 指本文件所在目录的绝对路径；命令行示例写作 `"$skill_dir"`，运行前先设好该变量。各客户端的目录和 MCP 注册见[客户端配置](references/client-setup.md)。

## 选择路线

| 任务 | 路线 | 指南 |
| :--- | :--- | :--- |
| 常规 2D DXF 新建、查询、批量修改、结构审计与白纸预览 | 无界面：`cad-dxf` MCP（`drawing_run` / `drawing_summary` / `drawing_preview`）；没有 MCP 时用已可用的 `ezdxf` | [无界面 DXF 与 AutoCAD MCP](references/headless-dxf.md) |
| 规则 DXF 与原生 DWG 互转、无界面原生 AutoLISP | 无界面：`cad-dxf` MCP 的 `autocad_convert` / `autocad_run_lisp`（macOS 原生 `AcCoreConsole`），或独立脚本 [dxf_to_dwg.py](scripts/dxf_to_dwg.py) | [无界面 DXF 与 AutoCAD MCP](references/headless-dxf.md) |
| 保留既有布局、块、外参和样式的 DWG 改图；读取画布选区；AutoCAD 原生三维实体；按既有布局打印；用户明确要求操作 AutoCAD 桌面端 | **优先** `cad-dxf` MCP 原生桌面桥接（`autocad_live_*` + `AcMcpBridge.bundle`）；未装桥接或遇弹窗交互时回退桌面 GUI + AutoLISP | 下文 [AutoCAD 桌面操作](#autocad-桌面操作) |
| SketchUp 无头盘点、审计、提缩略图、检索、转存旧版与无头导出 OBJ（无需打开桌面软件） | 无头：`sketchup` MCP Rust 引擎（`skp_headless_info` / `skp_headless_extract_thumbnail` / `skp_headless_scenes` / `skp_headless_tags_materials` / `skp_headless_hierarchy` / `skp_headless_find` / `skp_headless_export_obj` / `skp_headless_save_version`）或 CLI `sketchup-mcp-rs` | [SketchUp MCP](references/sketchup-mcp.md#2-无头引擎工具与-cli-速查skp_headless_零桌面依赖) |
| SketchUp 桌面建模、建筑改版、多视角审图、室内算量、分析图与 SKP 交付 | 桌面实时：`sketchup` MCP（`sketchup-mcp-rs` 懒加载上游 v1.10.0+ 及 12 项建筑增强工具） | [SketchUp MCP](references/sketchup-mcp.md) |
| 建筑/室内渲染图与效果图（默认，未指定 Blender 时） | **优先使用当前宿主 Agent 原生生图/图生图能力**（如 Antigravity 自带的 Nano Banana / `image-generator`），以定稿 SketchUp 机位底图（`capture_views` / `export_png`）为参考出图，严禁擅改方案几何 | [渲染路线与图模交接](references/pipeline-handoff.md#sketchup--渲染图默认原生生图-vs-blender) |
| SKP 导入 Blender、物理精准渲染与场景构建（用户明确指定 Blender 时） | [blender_render.py](scripts/blender_render.py)：无界面 CLI，或在 Live MCP 中调用 `blender_render.run(...)`；SketchUp 用 `9876`，Blender MCP 用 `9877` | [Blender 渲染](references/blender-render.md) |
| 实物照片复刻、异型局改、开口厚度与隆起、纹理接缝 | 对齐机位，分开核对轮廓、局部剖面、灰模和成品材质 | [实物复刻与验收](blender-workbench/SKILL.md) |
| 依据建筑照片、室内透视或图纸复刻空间 | 区分实测和推断，固定相机，多视角检查洞口净距和构件位置 | [空间复刻与尺寸](blender-reference-scene/SKILL.md) |
| Blender 5.2/5.3 通用建模、材质、动画、合成、渲染和导出 | 从 [blender-core](blender-skills/blender-core/SKILL.md) 按任务只读所需子技能，示例中的 `skills/` 对应 `<skill_dir>/blender-skills/` | [5.x API](blender-skills/blender-core/references/api-changes-5x.md) 与 [bpy 用法](blender-skills/blender-core/references/bpy-patterns.md) |
| Blender 建筑、室内、景观建模与出图的制作要点：相机构图、灯光、材质、陈设、植物配景、环境、大场景组织、合成 | 按需选执行路线和脚本，再从[参考库索引](blender-library/index.md)按任务读对应指南 | 参考库只有文字说明；`bpy` 写法以 blender-core 的 5.x 规则为准 |
| 建筑分析图单独出图、用于展板或汇报 | 按图种选用真实地图、CAD 底图和项目模型，核对图面与方案的一致性 | [建筑分析图制作规范](#建筑分析图制作规范) |
| 建筑方案汇报 PPTX、按参考排版、保版精修、客户预览 PDF | 用定稿图模和勘测资料做可编辑 PPTX；明确锁定版式或允许重排 | [建筑汇报 PPT：设计、局改与交付](architecture-ppt-design/SKILL.md) |
| 建筑、室内、竞赛及客户汇报展板 | 先读右侧指南。用内置 Photoshop MCP 按区制作，每次看回图再决定下一步，发现偏差先改、再看。交付可编辑分层 PSD。 | [展板制作与逐步看图](references/photoshop-mcp.md) |
| 跨软件衔接，如 CAD 底模 → SketchUp → Blender → 展板 | 每次交接都核对单位、已知尺寸和源文件版本 | [跨软件衔接](references/pipeline-handoff.md) |

## 开工前

1. **记下本轮验收依据。** 从需求中记下目标文件、单位、修改范围、交付格式和关键尺寸。客户同时委托 PPT 和展板但分批制作时，分别记录本轮页数和展板尺寸，不把展板图幅套给 PPT，也不提前制作后续交付物。已有文件按授权原位更新或另存副本，不改动无关内容。
2. **先读源件，再开应用。** 对聊天附件，特别是指向应用缓存的 `@file` 路径，用制作流程实际访问文件的环境尝试二进制只读打开并读取少量字节（如 Python `with open(path, 'rb') as f: f.read(16)`）。路径存在、能读到文件大小、应用启动命令返回成功，都不等于附件可读。区分路径不存在和文件存在但拒读；关键源件读不到，优先用已有可读副本，否则只请用户从原应用另存到项目目录后重传必要文件。未读的原件不拿截图冒充，也不发打开失败的文件当成品。
3. **区分资料用途。** 用项目勘测资料确认基地和边界，用定稿 CAD/SKP 确认方案几何；异地参考只借用读图顺序和图面组织，不沿用它的底图、地名或周边点位。要求卫星图区位配实拍时，先核对实际点位与建筑名称，再将同一编号用于地图标记和实拍图注，附可核查的图源。没有核实到照片就明确缺项，不以效果图、生成图或其他建筑照片代替。
4. **检查所需工具。** 按所选路线确认工具可用：
   - 无界面 DXF / DWG：调用 `autocad_status` 确认 `drawing_summary` 与本机 `AcCoreConsole` 可用；无 MCP 时确认 `python3 -c "import ezdxf"` 与 `AcCoreConsole`（或 `ACCORECONSOLE_BIN`）。
   - AutoCAD 桌面：优先调用 `autocad_live_status` 确认 `AcMcpBridge.bundle` 实时桥接已连通（未启动 AutoCAD 时可用 `auto_launch=True` 后台拉起公制新图）；无桥接时再确认客户端桌面控制工具能读到目标 AutoCAD 窗口。
   - SketchUp：纯盘点/检索/审计/版本转换/导 OBJ 直接调用无头工具 `skp_headless_*`（无需启动桌面软件）；需桌面交互建模或视口截图时确认 `ping` 与 `model_info` 响应（未启动时调用 `ensure_sketchup` 拉起），建筑/改版任务沿用原模型标签体系，不强套室内算量码。
   - Blender 有磁盘文件时优先后台运行 `run_in_blender.py --tool env_report`。检查未保存的桌面场景用 `blender`，API 查询和独立试验可选 `blender_lab`。见 [MCP 配置与排错](references/blender-mcp.md)。
   - 展板 PSD 离线结构与文字审查：直接调用 `photoshop_audit_psd` 或 `ac-tools psd-audit`（无需打开 Photoshop 或安装 `psd-tools`）；需要实时排版看图时再用 `photoshop_ping` 核对连接并确认有 `photoshop_inspect_canvas`。已有文档先确认 ID、看原版。缺少自动回图时按[手动回看](references/photoshop-mcp.md#边做边看边改)逐步检查。
   - 工具缺失时说明影响范围和对应指南；不要擅自换成交付不同格式或文件的路线。

## 建筑分析图制作规范

新建、更新或复核建筑分析图时，按下表执行。按本轮任务选择图种，无需每次凑齐十类。先核对地图、地形图、总平、各层平面与模型的版本、方向和定位，再提取几何、分色和标注。缺少关键依据时说明缺口，不凭空补画。

| 分析图 | 制作方法与核对要点 |
| :--- | :--- |
| 区位分析 | 从真实地图提取道路、水系和建筑轮廓，从城市、片区逐级放大到项目位置。核对各级定位点和地名。 |
| 基地分析 | 以 CAD 地形图为底，叠加周边建筑、道路、河流及景观界面，核对用地红线与现状道路的关系。 |
| 场地分析 | 以本案总平面图为底，按实际边界区分建筑、广场、绿地和水体，核对出入口与各空间的联系。 |
| 外部交通 | 弱化总平底图，用不同颜色的箭头区分人行、车行和骑行。沿真实道路接到相应出入口或停放点，图例与箭头对应。 |
| 设计理念 | 从场地条件和空间体验提炼构图过程，画清每个设计决定的依据。滨河项目可从滨河环境、院落和穿堂视线展开，其他项目按自身条件提炼。 |
| 体块生成 | 在 SketchUp（SU）中从基础体量开始，保持同一轴测视角与比例，按方案逐步表现退台、开廊、屋面生成等变化。末步与定稿模型对照。 |
| 功能分析 | 从真实项目模型导出分层轴测图，沿各层实际房间边界按功能填色。同类功能跨层同色，核对房间用途与图例。 |
| 流线分析 | 在简化平面或轴测图上，沿实际门洞、走廊和楼梯绘制箭头。从起点走查到终点，检查是否穿墙、断路或跨层错位。 |
| 日照分析 | 设置项目真实地理位置、真北、日期、时区和时间，固定视角导出不同时刻的阴影，标明对应时刻。 |
| 通风采光 | 结合实际门窗、天窗和剖面，分别绘制气流与采光路径。核对进出风口、可开启部位、采光口及遮挡关系。 |

交付前将分析图与同版底图、模型逐项对照。日影和通风采光示意要与定量模拟结果区分，未做计算或模拟时不声称已验证性能。

## CAD 工程图规则

- 新建工程图，或用户未指定完整制图规范时，按[国标制图规范与分级验收](references/gb-drafting-standards.md)落实幅面、线宽、图层、字高和标注。机械零件图还要画全剖视后壁轮廓；建筑图还要核对轴号、标高和索引符号。验收按 L1–L4 门禁执行。
- 局部改图沿用原图标准，保留无关的图层、布局、块、外参和样式。
- 先从需求记下关键几何、实体类型、语义图层和输出格式，作为验收依据。
- 建筑局部改图先对齐底模，再按[建筑改版与出图验收](references/gb-drafting-standards.md#建筑改版与出图验收)核对受影响的图纸、模型和说明。

## 验收与交付

- **关键位置或局部修改范围**：按批准底图或任务书写 [DXF 验收规则](references/dxf-qa.md)，核对轴线端点、弧墙半径、标高文字或同源改图范围。移动墙或轴线时核对端点坐标。
- **正式交付 DWG、DXF、PDF 或 PSD**：对准备复核的文件建立[交付版本记录](references/delivery-review.md)，注明布局、页码和检查项。完成 DWG 重开、尺寸实测和 PDF 视觉检查后再验证版本；文件有变化就重新复核。
- **对照两版 PDF**：按[可选 PDF 叠图](references/pdf-overlay.md)逐页对齐并定位差异。线宽、字体和打印比例按最终纸面核验；预期外观一致的重打件可逐页渲染比对。
- **建筑汇报 PPTX**：从交付路径重开核对页数、版式、实际字体与图件编辑性；客户预览 PDF 另存并检查页码、水印和裁切。见[建筑汇报 PPT](architecture-ppt-design/SKILL.md)。
- **展板 PSD** 保留真实分组、独立图层、可编辑文字，禁止拼合和栅格化文字。整套并排核对主次、风格和重复图，再逐区按原尺寸检查。按[终稿复核](references/photoshop-mcp.md#终稿复核)逐板运行 `photoshop_audit_psd` / `ac-tools psd-audit`（或 [psd_audit.py](scripts/psd_audit.py)）并传入 `--expected-text`，清零 `FAIL`，重开终稿试改并核对导出文件。
- **原生生图渲染图**：与同机位 SketchUp/CAD 底图逐项比对体量、门窗洞口、屋面收口和透视比例，确认未发生擅自改形；不得以生成效果图冒充现场实拍照片。
- **Blender 交付**按用途做[网格检查](blender-skills/blender-asset-qa/SKILL.md)。复刻另对照原图、重点局部和第二机位。GLB 等交换格式从最终交付路径[独立回读](blender-skills/blender-interchange-qa/SKILL.md)。区分运行成功、各检查通过和未核实部分。
- **可编辑 SKP**：按 [SketchUp L1–L4 分级验收](references/sketchup-mcp.md#7-建模与-l1l4-分级验收)执行 `check_model`、运行 `skp_headless_info`（默认 `verify_sdk=true`）或 `sketchup-mcp-rs audit --verify-sdk`（或 [skp_audit.py](scripts/skp_audit.py) `--verify-sdk`）校验文件头/版本/容器/PNG 缩略图与 `SketchUpAPI.framework` 真实可读性，并在桌面端用 `capture_views` 视觉抽查。

## AutoCAD 桌面操作

### 优先路线：原生桌面桥接（`autocad_live_*`）

安装技能内置的 [AcMcpBridge.bundle](mcp/autocad/bridge/build_and_install.sh) 后，`cad-dxf` MCP 通过本机 Unix Domain Socket 直连运行中的 AutoCAD for Mac（免抢焦点、免中文输入法干扰、免辅助功能权限）：

1. 调用 `autocad_live_status` 检查连通性、活动文档、`CTAB`、`TILEMODE`、`CVPORT`、`INSUNITS` 与 `CMDACTIVE`；需要从零启动时传 `auto_launch=True`。多标签切换、打开既有 DWG 或以 `acadiso.dwt` 新建空白图，使用 `autocad_live_documents`（`list` / `open` / `new` / `activate` / `close`）。
2. 编辑前调用 `autocad_live_doc_info` 一次读取完整路径、布局、图层状态、实体统计、块与外参；若用户要求修改屏幕上选中的图元，调用 `autocad_live_get_selection` 无损读取实时选区句柄与几何（不清空画布高亮）。
3. 执行改图调用 `autocad_live_run_lisp`：默认 `undo_group=True` 在 AutoCAD 真实命令纤程中执行并包成一个撤销组（用户按一次 `Cmd+Z` 即可整组撤销）；纯只读查询或高速 `entget`/`entmake` 可传 `fast=True`（注意 `fast=True` 下勿调用 `(command ...)`）。长批量任务仍可按[批量脚本与失败恢复](references/batch-workflow.md)组织。
4. 视觉核验可调用 `autocad_live_snapshot`（默认 `mode="dxf_preview"` 无损导出白纸高对比度 PNG/SVG；`mode="window"` 截取实时窗口）。保存、重开校验与 PDF 出图按 [AutoLISP 与文件操作](references/autocad-operations.md)执行。

### 回退路线：GUI 桌面操控（未装桥接或遇弹窗交互时）

1. 用[桌面操作指南](references/desktop-runners.md)聚焦 AutoCAD（2027 版的 bundle ID 是 `com.autodesk.AutoCAD2027`）。
   - 在开始页先打开目标文件，或为新图选择符合单位的样板。
   - 新建图纸时，若当前活动文档已有实体，必须先新建空白图（公制优先 `acadiso.dwt`），不得在上一轮遗留的图纸上续画或覆盖。
   - 修改前回读完整路径、`CTAB`、`TILEMODE`、`CVPORT` 和 `INSUNITS`，确认图面单位、空间、WCS/UCS 和目标对象。注意：当前在布局标签内时，也可能正在视口里编辑模型空间。
   - 按用户要求原位更新、另存或建立副本。
2. 从可访问性树定位 `commandPane` 下的 `cmdInput`。确认目标窗口和提示符空闲后，原样输入一条命令或完整的单行表达式，核对文本与焦点，再按一次 `Return`。空输入框上的 `Return` 可能重复上一条命令。
3. 简单操作可直接用 AutoLISP。多实体修改按[批量脚本与失败恢复](references/batch-workflow.md)先加载助手，再执行本次任务。脚本写入前核对上下文，记录返回结果，恢复临时变量，并把本次操作放进一个撤销组。
4. 用 `cmdHistory` 或可见提示符核对结果。遇到弹窗、文档切换或结果不明时，刷新窗口状态，先读回已有改动，再决定是否重试。无法聚焦到确切的图纸时，暂停发送命令。
5. 按 [AutoLISP 与文件操作](references/autocad-operations.md)保存和验证。
   - 重开 DWG/DXF，核对关键坐标、尺寸、空间、图层和原生实体类型。
   - PDF 检查同版实际页面的图幅、比例、字体、线型、线宽和裁切。
   - 交付 DWG 时核对重开后的首屏。
   - 打印带尺寸的工程图时，按[出图验收](references/gb-drafting-standards.md#建筑改版与出图验收)比对实际标注读数，并在定比例视图中量取最终 PDF 上的纸面距离。

## 完成汇报

按以下内容如实汇报，没执行的检查不写成通过：

- 交付文件的绝对路径；
- 实际完成的检查和达到的验收级别（L1–L4）；
- 未核实的项目及原因；
- 需要用户确认或补充的参数，如材料、公差、规范版本或待复核尺寸。
