# SketchUp MCP 无头 + 桌面双引擎建模、多视角审图与验收

在 macOS 上通过技能内置的原生 **Rust 双引擎 MCP**（[mcp/sketchup/](../mcp/sketchup/)，`sketchup-mcp-rs v2.0.0`，安装至 `~/.local/bin/sketchup-mcp-rs`）统一操作 SketchUp：

1. **无头引擎**。`skp_headless_*` 通过本地 `SketchUpAPI.framework` 读取磁盘模型，可查询、检索、审计、导出 OBJ 或另存旧版，无需打开 SketchUp 桌面。正式验收用 `skp_headless_info` 或 `audit --verify-sdk` 核实模型能否重新打开。
2. **桌面实时引擎**。默认零 Node，Rust 通过 `127.0.0.1:9876` 按行收发 JSON。40 项基础工具与 12 项增强工具共用同一连接实现。磁盘工具与清单查询不会连接 SketchUp。保留 1.10.0 的输入 Schema、标签与工程量规则、场景、渲染包和网页漫游功能。

---

## 1. 首次编译与配置

1. **编译并安装 Rust 双引擎二进制**（需本机 Rust 工具链 `rustc`/`cargo` 与已安装的 `/Applications/SketchUp YYYY/SketchUp.app`）：
   ```bash
   bash "$skill_dir/mcp/sketchup/build_and_install.sh"
   ```
   产物自动安装到 `~/.local/bin/sketchup-mcp-rs` 与 `$skill_dir/mcp/sketchup/dist/sketchup-mcp-rs`。运行时自动探测最新年份 `/Applications/SketchUp YYYY/.../SketchUpAPI.framework/SketchUpAPI`（可用环境变量 `SKETCHUP_API_FRAMEWORK` 覆盖）。
2. 桌面模式使用随附的 [SU MCP Bridge 1.10.1](../mcp/sketchup/assets/bridge/)。先通过 `install_sketchup_bridge(dry_run=true)` 核对目录，再根据需要安装。也可用扩展管理器安装 [su_mcp.rbz](../mcp/sketchup/assets/bridge/su_mcp.rbz)。更新后重启 SketchUp，在 Extensions → SU MCP Bridge → Status 检查版本，保持令牌验证启用。
3. [注册客户端](client-setup.md#mcp-注册)时运行 `~/.local/bin/sketchup-mcp-rs`。可用 `SKETCHUP_MCP_HOST`、`SKETCHUP_MCP_PORT`、`SKETCHUP_MCP_TIMEOUT` 覆盖默认地址、端口和 120 秒超时。对本机桥接，令牌失效时会查找安装目录内对应端口的令牌。只有桥在执行前明确拒绝令牌时才允许重新认证。请求发出后超时或丢失回执，先查实际状态，不自动重复写入或撤销。保存结果不明、或保存过程中目标被改向时，工具保留现场。如果返回 `Pre-save backup`，请按该临时路径及时保留原件副本，核对目标路径与模型版本后再决定是否恢复。
   原位保存会在写入前复核当前模型的完整路径。随附的 1.10.1 Ruby 桥会在同一次调用中核对路径并保存该模型对象。已有上游 1.10.0 桥仍可使用，但客户端只能在发送前核对，`ping` 会提示升级；更新随附桥并重启 SketchUp 后即可启用执行时核对。
4. **开工连接检查**：
   - **纯查图/审计/转存/导出 OBJ**：直接调 `skp_headless_info` / `skp_headless_scenes` / `skp_headless_find` / `skp_headless_export_obj` / `skp_headless_save_version`，**不需要先开桌面 SketchUp**。
   - **需要桌面交互建模或视口截图**：未打开 SketchUp 时调用 `ensure_sketchup(path="/abs/target.skp")` 直接拉起本机最新版 SketchUp 打开目标文件并等待 `9876` 端口就绪；随后调用 `ping` 与 `model_info` 核对版本、完整路径与 `modified` 状态。

---

### 客户端处理与兼容方式

- `furnish_room` 按毫米检验房间跨度，单边最多 1 公里。距离原点远的正常房间可用。JavaScriptCore 的单次求值默认限时 30 秒，显式配置 `SKETCHUP_MCP_TIMEOUT` 时使用该值（1 至 3600 秒）。超时后会丢弃计算上下文。若此前已发送写入命令，先查模型状态再决定下一步。
- `plan_symbols` 和 `elevation_symbols` 先生成并校验最长边不超过 1400 像素的预览，再成套写出 JSON 和 DXF。两份输出放在同一卷可确保跨目录重命名可用。`export_for_render` 的目标目录必须是绝对路径，文件名只写单个名称。`export_web_walk` 请选真实目录，目标目录本身不能是符号链接。
- 原生程序内置工具定义和桥接资产。Rust 负责 TCP、参数校验、标签、输出与回滚。室内算量、模型与设计检查、家具布置及平立面符号复用 [SketchUp MCP 的 MIT 计算规则](../mcp/sketchup/assets/LICENSE)，在进程内用系统 JavaScriptCore 按需计算，无需 Node 服务或网络下载。
- 显式设 `SKETCHUP_MCP_NATIVE_BRIDGE=1` 强制原生。仅设置 `SKETCHUP_MCP_UPSTREAM` 才启用旧 Node 代理。两种模式均可设 `SKETCHUP_MCP_ENHANCED=0` 只使用基础接口。设置 `SKETCHUP_MCP_RUN_RUBY=0` 时不暴露 `run_ruby`，需要执行 Ruby 的增强操作也会报告不可用。
- 本机 release 版从启动到列出 60 个工具的 11 轮中位数从 195.2 ms 降至 13.9 ms。测试使用独立随机端口模拟桥，未计真实模型计算耗时。

## 2. 无头引擎工具与 CLI 速查（`skp_headless_*`，零桌面依赖）

检查磁盘定稿可直接用无头引擎。需要查看未保存修改或当前选区时使用桌面工具，并确认当前活动路径。

| 无头 MCP 工具 | 等价 CLI 子命令（`sketchup-mcp-rs ...`） | 核心能力 |
| :--- | :--- | :--- |
| `skp_headless_info` | `info <file.skp>` / `audit <file.skp> [--verify-sdk]` | **严格只读**：一次返回 `.skp` 文件头/ZIP 容器 CRC、真实 PNG 缩略图全帧解码与 SHA-256 审计 + C API 版本、单位、全局包围盒（mm）、实体统计、活动相机与 `ShadowInfo` 太阳角；`audit --verify-sdk` 与 `skp_headless_info`（默认 `verify_sdk=true`）会通过 `SketchUpAPI.framework` 验证旧版二进制与 2021+ 模型真实可读性（区分 `verification_scope: "container_only"` vs `"container_and_sdk"`） |
| `skp_headless_extract_thumbnail` | `extract-thumbnail <file.skp> <out.png>` | 安全提取 2021+ `.skp` 内嵌 PNG 缩略图；默认 `overwrite=false` 仅新建文件，严禁覆盖源文件（含软硬链接检测） |
| `skp_headless_scenes` | `scenes <file.skp> [--filter R]` | 列出场景、激活标记、保存标志位、对齐原生 `SUSceneActivate` 的真实隐藏标签（支持默认隐藏图层反转、父文件夹与仅存相机场景）及完整相机参数 |
| `skp_headless_tags_materials` | `tags <file.skp> [--include-definitions]` | 列出全部标签（含标签文件夹路径、有效可见性、场景默认显隐与含边/面/组/组件/剖切面的实体计数）、材质（RGB、透明度、贴图物理毫米尺寸）及可选组件定义统计 |
| `skp_headless_hierarchy` | `hierarchy <file.skp> [--max-depth N]` | 毫秒级群组与组件实例层级树，含 `entity_id`、`persistent_id`、标签、锁定状态与世界包围盒（mm） |
| `skp_headless_find` | `find <file.skp> [--name R] [--tag R] [--cursor TOKEN]` | 按名称、标签、定义、类型、空间范围等检索，支持[分页与完整性检查](#大模型检索与导出)。 |
| `skp_headless_export_obj` | `export-obj <file.skp> --folder <DIR>` | 临时目录完整暂存、全目标冲突与目录预检、`overwrite=true` 同卷备份/失败自动回滚的事务性无头三角化导出：Blender 就绪 `<name>.obj`（米、Y-up、处理镜像变换与继承材质/UV）、`<name>.mtl` + 内嵌贴图、`<name>_cameras.json`、`<name>_lights.json` 与 `<name>_sun.json` |
| `skp_headless_save_version` | `save-version <in.skp> <out.skp> --version V` | 无需开桌面软件即可转存旧版或当前版 SKP（统一别名解析支持 `latest`/`current`/`2021+`/`versionless`/`2026`/`2020`/`v2020`/`2018`/`8` 等），写后回读校验目标版本、禁止原位覆盖输入文件，并逐项汇报已执行与跳过项（如 API 14.0 跳过未使用材质清理） |

检索条件与场景名称按原字符串传递，方括号名称也不例外。数值范围须为六个有限数，三个方向的最小值均不得大于对应最大值。树形盘点若返回 `truncated=true`，按范围重新检查。需要另存时提供明确路径，省略路径表示保存当前文档。文件存在而本次写入未获证实时，先检查活动路径和文件状态。

### 大模型检索与导出

`skp_headless_find` 单次默认返回 100 项，最多 500 项。用返回的 `next_cursor` 原样作为下次的 `cursor`（CLI 用 `--cursor`）。保持文件、过滤条件和深度一致，模型变化后重新查询。`max_scan`（`--max-scan`）控制单页访问量，默认上限为 200000 个节点，途经的组和组件也占用额度。

要查全或确认不存在时，即使本页没有命中，只要仍有下一页就继续查询。核对 `truncated` 和 `truncation_reasons`。若深度不足，增大 `max_depth`（`--max-depth`，默认 6，最多 128）后从头查询。需要完整盘点时，层级、场景或标签的返回数量不足也应分范围核查。

OBJ 导出检测到循环或超出深度上限时停止发布。可先在副本整理层级，或改用经验证的其他导出路径。不要拿目录里的上一次导出当成本次结果。

---

## 3. 桌面实时场景分流：建筑改版 vs 室内精装算量

上游 MCP 内置了室内精装 18 码标签体系（`FL-01`、`WL-01`、`SK-01`…），但**切勿盲目套用到所有项目**。开工先分流：

| 任务类型 | 标签与分组规范 | 首选工具集 |
| :--- | :--- | :--- |
| **既有 SKP 改版 / 公建方案 / 场地体块 / 异形构件** | **严格沿用原模型标签与楼层分组**，不强行新建 `FL-01` 等室内算量码；只守底线：**原始边面一律留在 `Untagged`，群组/组件挂标签，法线朝外一致** | 先用 `skp_headless_*` 盘点，桌面端用 `get_hierarchy`、`find_entities`、`inspect_entity`、`list_scenes`、`manage_scene`、`set_camera`、`set_visibility`、`capture_views`、`edit_material`、`fix_geometry`、`create_box` / `create_shape`、`run_ruby` |
| **室内精装从零建模 / 工程量清单（BOQ） / 室内审图** | 采用 `<CODE>-<NN> <规格说明>` 体系（一标签 = 一规格 = 一条清单项）；房间为无标签命名群组，跨楼层按楼层群组嵌套 | `setup_tags`、`create_room`、`insert_furniture` / `furnish_room`、`interior_takeoff`（支持 `by_room` 与 `compare_with`）、`check_design`、`create_scenes` |
| **三维转二维 CAD 图块 / 客户网页漫游** | 保持构件独立成组/组件并有清晰名称或标签 | `plan_symbols`（含 `ceiling: true` 与 `building: true`）、`elevation_symbols`、`export_web_walk` |

---

## 4. 桌面工具路由速查

按任务选择专用工具或 `run_ruby`。复杂曲面、布尔放样、批处理、独立测量和专用工具未覆盖的查询可直接用脚本。只读 Ruby 传 `undo_step: false`，写入前核对活动路径和编辑上下文。

| 需求 | 首选工具 | 关键要点 |
| :--- | :--- | :--- |
| 磁盘 `.skp` 盘点/检索/审计/降版本/无头导 OBJ | `skp_headless_*` | 不开桌面 SketchUp，带内存热缓存，秒级完成 |
| 浏览运行中模型楼层/群组树 | `get_hierarchy` | 只读，不标脏模型，不进 Undo 栈 |
| 按名称/标签/类型/包围盒找构件 | `find_entities` | 自动 NFC 规范化，兼容 macOS 中文名 |
| 查单个构件尺寸、实体状态与子面材质 | `inspect_entity` | 直接暴露 `inner_face_materials`，一眼看出组材质为何被子面遮盖 |
| 查已有场景列表与相机 | `list_scenes` | 支持 `filter` 正则过滤（适配百场景建筑大模型） |
| 瞬间切场景 / 建场景 / 更新 / 删除 | `manage_scene` | `action="activate"` 自动关闭转场动画且不污染 Undo 栈 |
| 精确定位相机或特写聚焦构件 | `set_camera` | 支持 `eye`+`target`+`fov` 或 `zoom_to_ids`+`direction` |
| 批量显隐标签 / 独显标签 / 隐显实体 | `set_visibility` | 支持 `solo_tags`、`show_tags`、`hide_tags`、`hide_ids` |
| 读写地理位置、真北与日照时刻 | `set_shadow_info` | 正确处理 SketchUp UTC 太阳钟偏移，直接返回太阳高度角与方位角 |
| **一次调用批量多视角审图/出序列图** | `capture_views` | 1–8 视角合并单次往返，默认 JPEG 提速省 token，支持临时标签和阴影设置。混用场景、当前视图和构件特写时，每张从原视图开始。可通过回执 `restored` 核对活动场景是否恢复 |
| 材质贴图、透明度、强制清子面材质 | `edit_material` | 支持 `alpha`、`texture_path`、`texture_width_mm` 与 `clear_inner_face_materials: true` |
| 反面修复、阵列/镜像复制、炸开、无弹窗导 CAD | `fix_geometry` | `orient_faces` 闭环修复反面实体；`import_file` 自动关摘要弹窗并预警大坐标 |
| 模型体检 | `check_model` | 只读检查当前桌面模型的未编组裸面、裸面挂标签、反面实体、重叠件与超大贴图。先核对活动路径。 |
| 清理未使用资源 | `purge_unused` | 会删除未使用的组件定义、材质和标签。仅在本轮允许清理时使用，保留后续编辑要用的资源。 |
| 安全保存与旧版 SKP 交付 | `save_model` / `skp_headless_save_version` | 自动建父目录、校验落盘字节数并回读 `.skp` 头版本；支持 `"2021"` / `"2020"` / `"2018"` 等 |
| 导出效果图底图 | `capture_views` / `export_png` | 按[渲染路线](pipeline-handoff.md#渲染路线)选择图生图或三维流程，定稿先锁定机位和方案几何。 |
| 导出三维渲染包 | `skp_headless_export_obj` / `export_for_render` | 磁盘定稿用无头导出，未保存修改走桌面。核对 OBJ、材质、相机、灯光和日光文件。两种导出在 `overwrite=true` 时会同步移除明确设为 `false` 的 `export_cameras`、`export_lights`、`export_sun` 对应的同名 JSON。发布失败时一起回滚。 |

---

构件特写会叠加嵌套实例的变换。一个实体 ID 在多个位置出现时，默认合并取景，回执中的 `shared_placements` 列出对应的放置数量。若只想看其中一个，可指定上级实例、用明确的 `eye` 和 `target`，或用 Ruby 沿实例路径定位。出现 `conservative_bounds` 时，范围包含了大量不同朝向或缩放的实例，宜用于总览，精确尺寸另行核对。截图回执的宽高来自实际图像。

日照时间 `time_iso` 和 `shadow_time_iso` 按输入的当地钟面时间取值，可写到分钟或秒。日期必须有效。时区后缀不会再次换算时刻，时区与夏令时分别由 `tz_offset` 和 `daylight_savings` 控制。

## 5. 建筑分析图在 SketchUp 中的操作规程

配合 [建筑分析图制作规范](pipeline-handoff.md#建筑分析图制作规范)，用 SketchUp 生产分析底图时遵循以下规程：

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

## 6. SketchUp Ruby API 实战避坑（使用 `run_ruby` 时必读）

1. **单位铁律**：专用 MCP 工具的长度输入全部为 **mm**；`run_ruby` 内 Ruby API 内部单位为 **英寸**，长度一律写 `3600.mm`、`3.6.m`，读回一律用 `.to_mm`，禁止裸数字。
2. **只读查询必传 `undo_step: false`**：`run_ruby` 默认 `undo_step: true`，纯查询/切视角脚本不关会塞满 Undo 栈并把 `model.modified?` 标脏。
3. **透明度属性在 `Material` 上不在 `Texture` 上**：读透明度用 `mat.alpha` / `mat.use_alpha?`，`texture.alpha?` 会抛 `NoMethodError`。
4. **`z = 0` 平面法线默认朝 `-Z`**：在地面绘制闭合面后 `pushpull` 前必须判断 `face.reverse! if face.normal.z < 0`，否则会往下挤出反面实体。
5. **编辑上下文陷阱**：用户双击进入某群组时，`model.active_entities` 不是顶层且坐标处于局部坐标系（需 `model.edit_transform`）。写脚本前核对 `active_edit_path`。
6. **macOS 中文名 NFD/NFC 陷阱**：`model.layers["名称"]` / `model.materials["名称"]` 为精确字节匹配，查找已有名称请按 `.unicode_normalize(:nfc)` 比较。
7. **组材质与共享组件**。面级材质优先。先用 `inspect_entity` 查看子面和实例数。要让子面继承指定组的材质，可用 `edit_material(..., clear_inner_face_materials: true)`。工具递归清理正面，`back_too: true` 同时清理背面，按需隔离与未选实例共享的定义。若目标本身在重复的父组件内，先将目标所在的父级路径逐层设为唯一，再重新读取子实体 ID。检查选中与未选实例。改同名材质的颜色、透明度或贴图会影响全部引用处。局部改色可另建材质，复用旧材质且要保留原属性时传 `update_existing: false`。
8. **太阳钟时间（`ShadowTime`）陷阱**：SketchUp 将**当地太阳时**装在 `Time` 的 **UTC 字段**中（如北京时间 14:35 存为 `14:35 UTC`）。读取请用 `.utc`，写入请用 `Time.utc(y, m, d, hh, mm, ss)`，或直接使用 `set_shadow_info`。
9. **新建组件避坑**：在群组内建形再调用 `group.to_component`，不要向裸 `definitions.add` 填几何（易触发 deleted Entities 异常）；`add_faces_from_mesh` 须传三角形并手动柔化边线。

---

## 7. 建模与 L1–L4 分级验收

正式交付可编辑 `.skp` 时按以下四级核验。只做盘点、局部研究或方案探索时，按任务核对所用数据和受影响部分。

- **L1 执行回执**。核对 `ok`、`bounds_mm` 和预期位置。写入结果不明先回读，确认改错且可以安全撤销时才撤销。不要盲目重放或连续撤销。
- **L2 模型健康**。桌面建模用 `check_model`。仅转存磁盘版本时，可对照转存前后的无头盘点、层级和关键尺寸核查，不必切换桌面模型。
  - 核查并清零本轮引入的 `raw_top_faces`（顶层裸面）、`raw_tagged`（原始边面挂标签）、`inside_out`（反面实体，可用 `fix_geometry(action="orient_faces")` 修正）、`duplicates`（同位重叠件）；
  - 复核 `mixed_orientation`、`heavy_textures`、`untagged_geometry`；正式交付前按需执行 `purge_unused` 瘦身。
  - 若为室内精装/算量任务，加跑 `check_design` 与 `interior_takeoff` 核对净高、门宽、碰撞与房面积差。
- **L3 落盘、无头回读与版本实测**：
  - 新文件或副本用 `save_model(path="/abs/new.skp")`（涉及旧版交付传 `version` 或用 `skp_headless_save_version`）；原位保存前先确认活动模型完整路径。转为 2020 及更早格式时可另存至新文件，原位转换须显式传 `overwrite=true`。普通保存不受影响。
  - 在磁盘最终路径运行无头校验（推荐原生 Rust `skp_headless_info` 或 CLI `sketchup-mcp-rs audit --verify-sdk` / `scripts/skp_audit.py --verify-sdk`）核对文件头、实际版本、ZIP 容器完整性、PNG 缩略图全帧解码与 `SketchUpAPI.framework` 真实可读性（特别是 ≤2020 旧版二进制截断检测）：
    ```bash
    sketchup-mcp-rs audit "/abs/delivery.skp" --expected-version 2021+ --require-thumbnail --verify-sdk
    ```
  - 桌面端需要进一步逐层核对时，用 `open_model` 重开并抽查 `inspect_entity` 与各交付场景。
- **L4 多视角视觉交叉审查（`capture_views`）**：
  - 按模型选择总览、分层、关键立面或剖面与修改特写，可分批调用 `capture_views`。检查反面、穿模、悬空、贴图、文字、剖切位置及遮挡。
  - 需要效果图时按[任务选择渲染方法](pipeline-handoff.md#渲染路线)。单张快速试色可用机位底图做图生图，逐张比对方案几何。
  - 多视角、光影和材质需一致或交付 `.blend` 时，可按 [Blender 渲染指南](blender-render.md)导入同版 OBJ、相机与日光。

已在 macOS Apple Silicon + SketchUp 2026（26.0.428，C API 14.0）+ SU MCP Bridge v1.10.0 + `sketchup-mcp-rs v2.0.0` 实测 534 万面 / 1,372 万边 / 112 场景超大型建筑模型无头热缓存秒读（`0.4 ms` 场景 / `0.2 ms` 结构树）、无头旧版转存、无头 OBJ 导出直通 Blender 5.3.0（Metal GPU，坐标误差 `0.00 mm`）及桌面实时双引擎联调。
