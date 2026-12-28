# SketchUp MCP 建模、多视角审图与验收

在 macOS 上通过 [2ez4gcx/sketchup-mcp](https://github.com/2ez4gcx/sketchup-mcp)（推荐 **v1.10.0+**，带本机 `token_<port>.txt` 鉴权）与技能内置的零依赖增强入口 [enhanced.mjs](../mcp/sketchup/enhanced.mjs) 控制本机 SketchUp 桌面版。服务经 `127.0.0.1:9876` 与 SketchUp Ruby 扩展 **SU MCP Bridge** 通信。设置 `SKETCHUP_MCP_ENHANCED=0` 可回退到上游原版工具。

---

## 1. 首次配置与连接

1. **安装上游 SketchUp MCP（v1.10.0+）**：从 [2ez4gcx/sketchup-mcp Releases](https://github.com/2ez4gcx/sketchup-mcp/releases) 下载并校验 `.mcpb`（本质为 ZIP），解包到固定目录（推荐 `~/.local/share/sketchup-mcp/`），确保 `server/index.mjs` 与 `bridge/su_mcp.rb` 存在。
2. **安装或更新 SketchUp 扩展**：调用 `install_sketchup_bridge`（可用 `versions: ["2026"]` 限定年份），或在 SketchUp 扩展管理器安装同版 `su_mcp-*.rbz`，随后**完全退出并重启 SketchUp**（或确认 **Extensions → SU MCP Bridge → Status** 显示为最新版且开启 `Require access token`）。
3. **注册增强入口（零 `npm install` 依赖）**：将各客户端的 `sketchup` MCP 入口指向已安装技能目录下的 `$skill_dir/mcp/sketchup/enhanced.mjs`，并设置 `SKETCHUP_MCP_TIMEOUT=600`（大模型导出 OBJ 需 3–5 分钟）。若上游不在默认路径 `~/.local/share/sketchup-mcp/server/index.mjs`，通过环境变量 `SKETCHUP_MCP_UPSTREAM` 或参数 `--upstream <绝对路径>` 指定。完整多客户端命令见[客户端配置](client-setup.md#mcp-注册)。
4. **开工连接检查**：
   - 未打开 SketchUp 时，可先调用 `ensure_sketchup(path="/abs/target.skp")` 直接拉起本机最新版 SketchUp 并打开目标文件（跳过欢迎页），等待 `9876` 端口就绪。
   - 随后调用 `ping` 与 `model_info` 核对版本、活动模型完整路径与 `modified` 状态；用户提到选中构件时加查 `selection_info`。若同时开了多个 SketchUp 窗口，始终以 `model_info` 返回的完整路径为准。

---

## 2. 场景分流：建筑改版 vs 室内精装算量

上游 MCP 内置了室内精装 18 码标签体系（`FL-01`、`WL-01`、`SK-01`…），但**切勿盲目套用到所有项目**。开工先分流：

| 任务类型 | 标签与分组规范 | 首选工具集 |
| :--- | :--- | :--- |
| **既有 SKP 改版 / 公建方案 / 场地体块 / 异形构件** | **严格沿用原模型标签与楼层分组**，不强行新建 `FL-01` 等室内算量码；只守底线：**原始边面一律留在 `Untagged`，群组/组件挂标签，法线朝外一致** | `get_hierarchy`、`find_entities`、`inspect_entity`、`list_scenes`、`manage_scene`、`set_camera`、`set_visibility`、`capture_views`、`edit_material`、`fix_geometry`、`create_box` / `create_shape`、`run_ruby` |
| **室内精装从零建模 / 工程量清单（BOQ） / 室内审图** | 采用 `<CODE>-<NN> <规格说明>` 体系（一标签 = 一规格 = 一条清单项）；房间为无标签命名群组，跨楼层按楼层群组嵌套 | `setup_tags`、`create_room`、`insert_furniture` / `furnish_room`、`interior_takeoff`（支持 `by_room` 与 `compare_with` 对比）、`check_design`、`create_scenes` |
| **三维转二维 CAD 图块 / 客户网页漫游** | 保持构件独立成组/组件并有清晰名称或标签 | `plan_symbols`（含 `ceiling: true` 吊顶平面与 `building: true` 墙柱门窗）、`elevation_symbols`、`export_web_walk` |

---

## 3. 工具路由速查（避免滥用 `run_ruby`）

日常操作优先用专用工具，把 `run_ruby` 留给复杂曲面、布尔/放样或自定义批处理：

| 需求 | 首选工具 | 关键要点 |
| :--- | :--- | :--- |
| 浏览模型楼层/群组树 | `get_hierarchy` | 只读，不标脏模型，不进 Undo 栈 |
| 按名称/标签/类型/包围盒找构件 | `find_entities` | 自动 NFC 规范化，兼容 macOS 中文名 |
| 查单个构件尺寸、实体状态与子面材质 | `inspect_entity` | 直接暴露 `inner_face_materials`，一眼看出组材质为何被子面遮盖 |
| 查已有场景列表与相机 | `list_scenes` | 支持 `filter` 正则过滤（适配百场景建筑大模型） |
| 瞬间切场景 / 建场景 / 更新 / 删除 | `manage_scene` | `action="activate"` 自动关闭转场动画且不污染 Undo 栈 |
| 精确定位相机或特写聚焦构件 | `set_camera` | 支持 `eye`+`target`+`fov` 或 `zoom_to_ids`+`direction` |
| 批量显隐标签 / 独显标签 / 隐显实体 | `set_visibility` | 支持 `solo_tags`、`show_tags`、`hide_tags`、`hide_ids` |
| 读写地理位置、真北与日照时刻 | `set_shadow_info` | 正确处理 SketchUp UTC 太阳钟偏移，直接返回太阳高度角与方位角 |
| **一次调用批量多视角审图/出序列图** | `capture_views` | 1–8 视角合并单次往返，默认 JPEG 提速省 token，支持单视角临时标签/阴影覆写并自动无损还原视口 |
| 材质贴图、透明度、强制清子面材质 | `edit_material` | 支持 `alpha`、`texture_path`、`texture_width_mm` 与 `clear_inner_face_materials: true` |
| 反面修复、阵列/镜像复制、炸开、无弹窗导 CAD | `fix_geometry` | `orient_faces` 闭环修复 `check_model` 检出的反面实体；`import_file` 自动关摘要弹窗并预警大坐标 |
| 模型体检与清理 | `check_model` / `purge_unused` | 交付前必跑，定位未编组裸面、裸面挂标签、反面实体、重叠重复件与超大贴图 |
| 安全保存与旧版 SKP 交付 | `save_model` | 自动建父目录、校验落盘字节数并回读 `.skp` 头版本；支持 `version: "2021" / "2020" / "2018"` 等 |
| 导出默认效果图底图（未指定 Blender 时） | `capture_views` / `export_png` | 导出定稿机位高清底图，交由当前宿主 Agent 原生生图能力（如 Antigravity 自带 Nano Banana）渲染 |
| 导出 Blender 渲染包（指定 Blender 时） | `export_for_render` | 默认 `blender_script: false`（交由 `scripts/blender_render.py` 处理），自动写出 `<name>_sun.json` 同步日光 |

---

## 4. 建筑分析图在 SketchUp 中的操作规程

配合 [建筑分析图制作规范](../SKILL.md#建筑分析图制作规范)，用 SketchUp 生产分析底图时遵循以下规程：

1. **体块生成序列**：
   - 将各推演阶段放在同源独立标签（如 `01_原始体量` → `02_退台` → `03_架空开廊` → `04_屋面生成`），或在同一视角下按步骤组织；
   - 用 `set_camera` 锁定**平行投影**（`perspective: false`）与固定 `height_mm`；
   - 用 `capture_views` 一次传入多步 `{ label, solo_tags: [...] }`，传 `format: "png", transparent: true, output_dir: "/abs/diagrams"` 直接批量产出透明底图送入 Photoshop 展板。末步与定稿模型逐项核对。
2. **功能分层爆炸轴测**：
   - **严禁在交付原件上直接拉开楼层**！先 `save_model` 另存爆炸分析专用副本（如 `*_exploded.skp`），在副本中将各楼层群组沿 `+Z` 等距平移（`transform_entities`），按功能色涂装（`edit_material(..., clear_inner_face_materials: true)`），锁定平行投影导出，完成后关闭副本回到原件。
3. **日照阴影分析序列**：
   - 用 `set_shadow_info` 一次设好项目真实 `latitude`、`longitude`、`north_angle`、`tz_offset`（中国大陆为 `8.0`，`daylight_savings: false`）；
   - 固定机位后，用 `capture_views` 一次传入同一日期的多时刻（如 `shadow_time_iso: "2026-12-22T09:00:00"` / `12:00:00` / `15:00:00`），图名清晰标注日期与地方太阳时，且**与定量日照模拟区分表述**。

---

## 5. SketchUp Ruby API 实战避坑（使用 `run_ruby` 时必读）

1. **单位铁律**：专用 MCP 工具的长度输入全部为 **mm**；`run_ruby` 内 Ruby API 内部单位为 **英寸**，长度一律写 `3600.mm`、`3.6.m`，读回一律用 `.to_mm`，禁止裸数字。
2. **只读查询必传 `undo_step: false`**：`run_ruby` 默认 `undo_step: true`，纯查询/切视角脚本不关会塞满 Undo 栈并把 `model.modified?` 标脏。
3. **透明度属性在 `Material` 上不在 `Texture` 上**：读透明度用 `mat.alpha` / `mat.use_alpha?`，`texture.alpha?` 会抛 `NoMethodError`。
4. **`z = 0` 平面法线默认朝 `-Z`**：在地面绘制闭合面后 `pushpull` 前必须判断 `face.reverse! if face.normal.z < 0`，否则会往下挤出反面实体。
5. **编辑上下文陷阱**：用户双击进入某群组时，`model.active_entities` 不是顶层且坐标处于局部坐标系（需 `model.edit_transform`）。写脚本前核对 `active_edit_path`。
6. **macOS 中文名 NFD/NFC 陷阱**：`model.layers["名称"]` / `model.materials["名称"]` 为精确字节匹配，查找已有名称请按 `.unicode_normalize(:nfc)` 比较。
7. **组材质被子面遮盖**：SketchUp 中面级材质优先级高于组材质；给整组换材质无效时，用 `edit_material(..., clear_inner_face_materials: true)` 清理子面材质后再赋组材质。
8. **太阳钟时间（`ShadowTime`）陷阱**：SketchUp 将**当地太阳时**装在 `Time` 的 **UTC 字段**中（如北京时间 14:35 存为 `14:35 UTC`，在 `+0800` 系统直接 `.to_s` 会显示成 `22:35 +0800`）。读取请用 `.utc`，写入请用 `Time.utc(y, m, d, hh, mm, ss)`，或直接使用 `set_shadow_info`。
9. **新建组件避坑**：在群组内建形再调用 `group.to_component`，不要向裸 `definitions.add` 填几何（易触发 deleted Entities 异常）；`add_faces_from_mesh` 须传三角形并手动柔化边线。

---

## 6. 建模与 L1–L4 分级验收

交付可编辑 `.skp` 或跨软件交接前，按以下四级门禁执行并如实汇报（未执行不写通过）：

- **L1 执行回执**：工具返回 `ok`，核对返回 `bounds_mm` 的位置与量级是否符合预期；建错立刻 `undo` 重做，不往错误几何上打补丁。
- **L2 模型健康（必跑 `check_model`）**：
  - 核查并清零本轮引入的 `raw_top_faces`（顶层裸面）、`raw_tagged`（原始边面挂标签）、`inside_out`（反面实体，可用 `fix_geometry(action="orient_faces")` 修正）、`duplicates`（同位重叠件）；
  - 复核 `mixed_orientation`、`heavy_textures`、`untagged_geometry`；正式交付前按需执行 `purge_unused` 瘦身。
  - 若为室内精装/算量任务，加跑 `check_design` 与 `interior_takeoff` 核对净高、门宽、碰撞与房面积差。
- **L3 落盘、重开回读与版本实测**：
  - 新文件或副本用 `save_model(path="/abs/new.skp")`（涉及旧版交付传 `version` 如 `"2021"` / `"2020"` / `"2018"`）；原位保存前先确认活动模型完整路径。
  - 在磁盘最终路径运行静态审计脚本校验文件头、实际版本与 ZIP 容器完整性：
    ```bash
    python3 "$skill_dir/scripts/skp_audit.py" "/abs/delivery.skp" --expected-version 2021+ --require-thumbnail
    ```
  - 用 `open_model` 从最终路径**重开**，核对 `model_info`、抽查本轮修改构件的 `inspect_entity`（尺寸、标签、材质），并逐个激活分层/交付场景（`manage_scene(action="activate")`）核对本层构件、跨层楼梯与上下层遮挡。
- **L4 多视角视觉交叉审查（`capture_views`）**：
  - 一次调用 `capture_views` 抓取总览轴测 + 分层平面 + 关键立面/剖面 + 本轮改造局部特写，肉眼排查反面发蓝发灰、穿模、悬空、贴图拉伸、文字/剖面错位及遮挡问题。
  - **默认出效果图（未指定 Blender 时）**：先用 `capture_views` 或 `export_png` 输出定稿机位的高清无遮挡底图，直接调用当前宿主 Agent 的原生生图/图生图能力（例如 Antigravity 自带的 Nano Banana / `image-generator`）以底图为几何参考渲染，出图后必须对照原底图核查体量、洞口与透视未被改形。
  - **指定 Blender 物理渲染**：仅当用户明确要求用 Blender 渲染、需要物理精准光影或交付 `.blend` 时，调用 `export_for_render(folder=..., overwrite=..., blender_script=false, export_sun=true)`（若模型存在难以全清的反面可传 `doublesided_faces=true`），再交由 [blender_render.py](../scripts/blender_render.py) 自动读取 `_cameras.json`、`_lights.json`、`_sun.json` 并用 Apple Silicon Metal GPU 出图；见 [Blender 渲染指南](blender-render.md)。

已在 macOS + SketchUp 2026（26.0.428）+ SU MCP Bridge v1.10.0（开启 access token）+ `mcp/sketchup/enhanced.mjs` 实测百场景大型建筑模型巡检、检索、场景管理、日照角度读取、批量多视角 JPEG 截图、原生/旧版 SKP 保存及 `skp_audit.py` 静态校验。
