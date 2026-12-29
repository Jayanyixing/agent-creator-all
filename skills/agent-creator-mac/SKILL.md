---
name: agent-creator-mac
description: 在 macOS 上制作、修改或复核 DWG/DXF、SketchUp 模型、Blender 场景与渲染图、建筑分析图、建筑汇报 PPT 和可编辑 Photoshop 展板。支持 AutoLISP、图模交接、实物与空间复刻、打印出图及交付核验。
---

# Agent-creator-mac

按本轮成果和验收要求选方法，只读相关指南。`<skill_dir>` 是本文件所在目录，命令示例中的 `"$skill_dir"` 需先设为其绝对路径。环境配置见[客户端配置](references/client-setup.md)。

## 工作范围

- **只查或提建议**。读取源件，提供证据、判断和未核实项。跳过改图、保存和交付步骤。需要实验时用临时副本。
- **概念探索**。可比较多种构图、建模、材质和表现方法，标出假设，保留用户指定的约束。只需草案时不强制制作整套交付物。
- **修改与交付**。按授权范围修改，沿用批准底图和既有标准，保留范围外的内容。保护原件，不覆盖无关文件。分批委托按本轮格式、页数、尺寸和用途验收。
- **方法可选**。尊重用户指定的软件与路线。其余按精度、可编辑性、效率及可验证性选工具，可组合专用工具、自写脚本和原生操作。已验证的同类修改可批量执行，确保能回退并复核结果。工具缺失时可换等效方法，保留约定的格式和质量。
- **先确认依据**。在实际处理环境试读附件，尤其是应用缓存中的 `@file`。读不到时优先查找同版可读副本。依据勘测资料确定场地，依据定稿图模确定几何。异地参考只借用表达方式，实拍、生成图和模拟结果分清来源。
- **识别不完整结果**。检查错误、警告、截断标志、数量及范围。发现漏读、冲突或结果异常时，按需分页、缩小范围、独立计算或原生重开。核实前不宣称完整。写入结果不明时先回读，不盲目重放。

## 按任务选路线

| 任务 | 可用方法与检查重点 |
| --- | --- |
| DXF 查询、制图、预览 | [CAD 文件工具](references/headless-dxf.md)提供 `drawing_summary`、`drawing_preview`、`drawing_run`，可直接用 Python 和 ezdxf 处理复杂几何与批量复核。 |
| DWG 互转、无界面 AutoLISP | 需要原生内核时用 `autocad_status` 核对 AcCoreConsole，再用 `autocad_convert`、`autocad_run_lisp` 或 [dxf_to_dwg.py](scripts/dxf_to_dwg.py)。 |
| AutoCAD 桌面 | 涉及选区、原生实体、既有布局、块、外参或打印时，见[桌面桥接与 GUI 操作](references/autocad-operations.md#autocad-桌面操作)。写入前确认活动文档、空间、坐标系和单位。 |
| PDF 叠图 | [`ac-tools pdf-overlay`](references/pdf-overlay.md) 按控制点配准，区分增删几何和线宽变化。退出码 2 时先看 `ok` 和 `review_required`。 |
| 参考图与渲染图对比 | [`ac-tools img-compare`](blender-workbench/references/inspection.md) 输出并排图、叠图和诊断。无有效分割时只做视觉复核。 |
| SketchUp | [磁盘与桌面工具](references/sketchup-mcp.md)支持 `skp_headless_*`、`sketchup-mcp-rs` 和 Ruby。磁盘盘点、检索、转存、OBJ 导出可离线完成。桌面默认由 Rust 零 Node 直连本机 Ruby 桥（127.0.0.1:9876），先用 `ping`、`model_info` 核对文件路径和未保存状态。 |
| 建筑分析与跨软件交接 | 按[图种和依据](references/pipeline-handoff.md#建筑分析图制作规范)选用地图、图纸和模型。交接核对[版本、单位与控制尺寸](references/pipeline-handoff.md)。 |
| 建筑与室内渲染 | 按[渲染路线](references/pipeline-handoff.md#渲染路线)选原生生图、图生图或[三维渲染](references/blender-render.md)。多视角一致性、光影精度和材质迭代可直接用 Blender。定稿逐张对照同机位底图。 |
| Blender 建模、动画与导出 | 见 [Blender 核心指南](blender-skills/blender-core/SKILL.md)、[建筑参考库](blender-library/index.md)及[后台与桌面配置](references/blender-mcp.md)。磁盘文件可后台处理，未保存场景用 Live MCP。 |
| 实物与空间复刻 | [实物](blender-workbench/SKILL.md)核对轮廓、开口、厚度和局部剖面。[空间](blender-reference-scene/SKILL.md)区分实测与推断，检查净距和多视角一致性。 |
| 建筑汇报 PPT 与客户预览 | 按[汇报设计指南](architecture-ppt-design/SKILL.md)区分新稿、重排与保版局改。核实实际字体、页数、图件可编辑性和预览水印。 |
| Photoshop 展板 | 见[构图、批量修改与终稿复核](references/photoshop-mcp.md)。可用原生图层工具或 JSX。实时编辑核对文档 ID，离线审查可直接用 `photoshop_audit_psd`。 |

## 按成果验收

- **CAD 工程图**。项目或原图标准优先，缺省时参考[国标制图与分级验收](references/gb-drafting-standards.md)。改图检查相关平立剖和说明。用[DXF 规则](references/dxf-qa.md)或独立实测核对关键几何、轴线端点、尺寸与修改范围。正式出图重开终稿，核对首屏、布局、图幅、比例、线宽、字形和裁切。需要对版时可用 [PDF 叠图](references/pdf-overlay.md)。
- **可编辑 SKP**。按[模型验收](references/sketchup-mcp.md#7-建模与-l1l4-分级验收)核对交付版本、关键尺寸和多视角画面。确认桌面当前模型就是交付对象后，可运行 `check_model`。用 `skp_headless_info` 或 `sketchup-mcp-rs audit --verify-sdk` 从最终路径验证可读性。
- **Blender**。按用途做[网格和材质检查](blender-skills/blender-asset-qa/SKILL.md)，交换格式从交付路径[独立回读](blender-skills/blender-interchange-qa/SKILL.md)。
- **正式展板**。交付真实分组、独立图层和可编辑文字的 PSD，禁止拼合和栅格化文字。逐板用独立文字清单运行 [psd_audit.py](scripts/psd_audit.py) 并传入 `--expected-text`，清零 FAIL，重开每份终稿试改，复核实际导出和整套版面。
- **版本与汇报**。正式交付按适用范围记录[文件版本和核验项](references/delivery-review.md)。文件变化后复核受影响内容。报告最终路径、实际检查及影响使用的未验证项。仅核查时直接报告结论和依据。
