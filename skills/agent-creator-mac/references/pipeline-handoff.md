# 跨软件衔接与单位对照

一项任务跨 CAD、SketchUp、Blender 和 Photoshop 时，每次交接都要做三件事：

1. 确认单位。
2. 量一段已知尺寸。
3. 记下所用源文件的版本。

不要靠肉眼判断比例是否正确。

## 单位与坐标

| 环节 | 单位与坐标 | 交接时核对 |
| :--- | :--- | :--- |
| DXF / DWG | `INSUNITS`：4 = 毫米，6 = 米，0 = 未指定；模型按 1:1 绘制 | 用一段已知长度确认实际单位，不只看 `INSUNITS` |
| SketchUp MCP 工具 | `create_box`、`create_room` 等的长度参数一律为毫米 | 与模型界面显示的单位无关 |
| SketchUp `run_ruby` | Ruby API 内部长度单位是英寸 | 写 `3600.mm`、`3.6.m`，读回用 `.to_mm`；不要直接写裸数字 |
| `export_for_render` | OBJ 为米、Y 轴向上；相机、灯光与日光（`_sun.json`）JSON 为 SketchUp 原坐标（Z 轴向上，毫米）与太阳高度角/方位角 | `blender_render.py` 自动换算并同步日光，自行导入时要手动处理 |
| Blender | 1 个单位 = 1 米，Z 轴向上 | 在 Blender 中用 `ob.dimensions` 回读关键构件 |
| Photoshop | 像素 = `round(毫米 / 25.4 × ppi)` | 文档 ppi 与印刷要求一致 |
| PDF | 1 pt = 1/72 英寸 ≈ 0.3528 mm | 叠图控制点用 pt；量取纸面距离时关闭测量工具的比例换算 |

## CAD → SketchUp 底模

1. 在 CAD 侧另存副本，只保留轴网、墙线、柱等建模所需图层。确认单位，记下两处相距较远的已知点坐标。不改原图。
2. 导入 DWG/DXF 需要 SketchUp Pro。有两种方式：
   - 在桌面端用 **文件 → 导入**，选择与 CAD 一致的单位，并保留图纸原点。
   - 优先调用增强工具 `fix_geometry(action="import_file", path=路径, group_name="CAD底图", tag="RF-01 CAD底图", lock=true)`（或 `run_ruby` 调用 `Sketchup.active_model.import(路径, { show_summary: false })`，务必关掉摘要弹窗防止阻塞桥接）。
3. **避坑与核对**：SketchUp 的 DWG/DXF 导入默认单位跟随**上一次桌面导入面板记住的选项**，未必等于当前模型显示单位。导入后务必编组、放独立参考标签并锁定，随后立即实测两个已知控制点的间距——只要单位或原点有偏差，直接删除这次导入并重新导入，不要缩放底图凑尺寸。
4. **大坐标归零检查**：若规划总平坐标距原点超过 `1,000,000 mm`（1 km），SketchUp 视口裁剪（clipping）和 Blender 浮点精度都会严重抖动。经任务允许时，记录精确平移偏移量 `[dx, dy, 0]` 后将模型整体移近原点 `[0, 0, 0]`，回导 CAD 时再按原偏移量还原。
5. 按[建筑改版与出图验收](gb-drafting-standards.md#建筑改版与出图验收)逐层核对柱、墙和弧形立面，再按 [SketchUp 指南](sketchup-mcp.md#6-建模与-l1l4-分级验收)建模、自检和保存。

## SketchUp → 渲染图（默认原生生图 vs Blender）

- **默认路线（用户未明确指定 Blender 时）**：在 SketchUp 定好机位、场景图层与阴影方向并保存 SKP 后，用 `capture_views` 或 `export_png` 导出干净的定稿机位底图（关闭无关辅助线与文字遮挡），直接调用当前宿主 Agent 的原生生图/图生图能力（例如 Google Antigravity 自带的 **Nano Banana** / `image-generator`，其他客户端使用各自原生生图工具）基于底图渲染。生成后必须与原 SketchUp 底图逐项比对建筑体量、门窗洞口、层高和构图，严禁擅改方案几何。
- **指定路线（用户明确要求 Blender 渲染、物理精准光影或交付 `.blend` 时）**：若 `.skp` 已保存定稿，可直接用无头工具 `skp_headless_export_obj`（无需开桌面 SketchUp，毫秒级导出 OBJ、贴图、相机、灯光与 `_sun.json`）；若模型仍在桌面编辑中，调用 `export_for_render`（保持 `blender_script: false`、`export_sun: true`，若含局部反面可设 `doublesided_faces: true`），再按 [Blender 渲染指南](blender-render.md)交由 `blender_render.py` 导入并出图。不要导出 `.dae`。只要模型有修改，先在 SketchUp 改好、跑 `check_model` 并保存 SKP，再重新导底图或重新导出 OBJ，避免渲染与 SKP 不一致。

## CAD、渲染 → Photoshop 展板

- **CAD 图纸**：用 `_.PLOT` 出 PDF，按 L4 检查通过后，再作为智能对象置入。定比例图纸置入后，用上表的公式核对图上一段已知尺寸的像素长度。展板导出 PDF 后，在纸面上再量一次。
- **渲染图**：先按版面上图片框的毫米尺寸和 ppi 算出目标像素与宽高比。默认原生生图路线按该画幅比例生成高清成图并核对与底图一致；指定 Blender 路线时用 `--width` / `--height` 按该尺寸精确出图，避免放大位图导致模糊。
- **版本一致**：展板引用的图纸和渲染都应来自同一轮已复核的文件。正式交付时，把 PSD、PDF 和所用的 DWG/PDF 一起写进[交付版本记录](delivery-review.md)。
