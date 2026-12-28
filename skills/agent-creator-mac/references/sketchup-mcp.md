# SketchUp MCP 无头 + 桌面双引擎建模、多视角审图与验收

在 macOS 上通过技能内置的原生 **Rust 双引擎 MCP**（[mcp/sketchup/](../mcp/sketchup/)，`sketchup-mcp-rs v2.0.0`，安装至 `~/.local/bin/sketchup-mcp-rs`）统一操作 SketchUp：

1. **无头引擎（`skp_headless_*`，无需打开桌面 SketchUp）**：运行时动态 `dlopen` 本机已安装最新版 `SketchUp.app` 内的官方 `SketchUpAPI.framework`（arm64 原生 C API 14.0），带按 `(path, size, mtime)` 失效的只读模型热缓存，不开软件即可毫秒级读取 `.skp` 元数据/容器审计/缩略图、场景、标签/材质/组件定义、层级结构树、NFC 正则实体检索、无头导出 Blender 就绪 OBJ/MTL/贴图/相机/灯光/日光 JSON，以及旧版 SKP 转存与修复清理。
2. **桌面实时引擎（`127.0.0.1:9876`）**：懒加载对接上游 [2ez4gcx/sketchup-mcp](https://github.com/2ez4gcx/sketchup-mcp)（推荐 **v1.10.0+**，带 `token_<port>.txt` 鉴权）+ 12 项高频建筑增强工具（结构树、实体检索、构件深查、百场景过滤与无动画切换、自由相机/局部聚焦、标签显隐、日照时刻读写、批量多视角 JPEG/PNG 截图、材质贴图/清子面、反面修复与无弹窗导 CAD）。仅调用 `skp_headless_*` 时**不会拉起 Node 或连接桌面端**；设置 `SKETCHUP_MCP_ENHANCED=0` 可回退到上游原版。

---

## 1. 首次编译与配置

1. **编译并安装 Rust 双引擎二进制**（需本机 Rust 工具链 `rustc`/`cargo` 与已安装的 `/Applications/SketchUp YYYY/SketchUp.app`）：
   ```bash
   bash "$skill_dir/mcp/sketchup/build_and_install.sh"
   ```
   产物自动安装到 `~/.local/bin/sketchup-mcp-rs` 与 `$skill_dir/mcp/sketchup/dist/sketchup-mcp-rs`。运行时自动探测最新年份 `/Applications/SketchUp YYYY/.../SketchUpAPI.framework/SketchUpAPI`（可用环境变量 `SKETCHUP_API_FRAMEWORK` 覆盖）。
2. **安装上游桌面桥接（仅桌面实时编辑需要，v1.10.0+）**：从 [2ez4gcx/sketchup-mcp Releases](https://github.com/2ez4gcx/sketchup-mcp/releases) 解包 `.mcpb` 至 `~/.local/share/sketchup-mcp/`，调用 `install_sketchup_bridge`（或手动安装同版 `su_mcp-*.rbz`）并重启 SketchUp，确认 **Extensions → SU MCP Bridge → Status** 为最新版且开启 `Require access token`。
3. **注册客户端 MCP**：将各客户端的 `sketchup` MCP `command` 直接指向 `/Users/<user>/.local/bin/sketchup-mcp-rs`（详见[客户端配置](client-setup.md#mcp-注册)），配置 `SKETCHUP_MCP_TIMEOUT=600` 与 `SKETCHUP_MCP_UPSTREAM=~/.local/share/sketchup-mcp/server/index.mjs`。
4. **开工连接检查**：
   - **纯查图/审计/转存/导出 OBJ**：直接调 `skp_headless_info` / `skp_headless_scenes` / `skp_headless_find` / `skp_headless_export_obj` / `skp_headless_save_version`，**不需要先开桌面 SketchUp**。
   - **需要桌面交互建模或视口截图**：未打开 SketchUp 时调用 `ensure_sketchup(path="/abs/target.skp")` 直接拉起本机最新版 SketchUp 打开目标文件并等待 `9876` 端口就绪；随后调用 `ping` 与 `model_info` 核对版本、完整路径与 `modified` 状态。

---

## 2. 无头引擎工具与 CLI 速查（`skp_headless_*`，零桌面依赖）

凡磁盘上已有 `.skp` 文件的只读查询、检索、审计、版本降级或 Blender 交接，**优先走无头引擎**（同一模型连续查询命内存热缓存，534 万面大模型场景列表仅 `0.4 ms`、结构树 `0.2 ms`）：

| 无头 MCP 工具 | 等价 CLI 子命令（`sketchup-mcp-rs ...`） | 核心能力 |
| :--- | :--- | :--- |
| `skp_headless_info` | `info <file.skp>` / `audit <file.skp> [--verify-sdk]` | **严格只读**：一次返回 `.skp` 文件头/ZIP 容器 CRC、真实 PNG 缩略图全帧解码与 SHA-256 审计 + C API 版本、单位、全局包围盒（mm）、实体统计、活动相机与 `ShadowInfo` 太阳角；`audit --verify-sdk` 与 `skp_headless_info`（默认 `verify_sdk=true`）会通过 `SketchUpAPI.framework` 验证旧版二进制与 2021+ 模型真实可读性（区分 `verification_scope: "container_only"` vs `"container_and_sdk"`） |
| `skp_headless_extract_thumbnail` | `extract-thumbnail <file.skp> <out.png>` | 安全提取 2021+ `.skp` 内嵌 PNG 缩略图；默认 `overwrite=false` 仅新建文件，严禁覆盖源文件（含软硬链接检测） |
| `skp_headless_scenes` | `scenes <file.skp> [--filter R]` | 列出场景、激活标记、保存标志位、对齐原生 `SUSceneActivate` 的真实隐藏标签（支持默认隐藏图层反转、父文件夹与仅存相机场景）及完整相机参数 |
| `skp_headless_tags_materials` | `tags <file.skp> [--include-definitions]` | 列出全部标签（含标签文件夹路径、有效可见性、场景默认显隐与含边/面/组/组件/剖切面的实体计数）、材质（RGB、透明度、贴图物理毫米尺寸）及可选组件定义统计 |
| `skp_headless_hierarchy` | `hierarchy <file.skp> [--max-depth N]` | 毫秒级群组与组件实例层级树，含 `entity_id`、`persistent_id`、标签、锁定状态与世界包围盒（mm） |
| `skp_headless_find` | `find <file.skp> [--name R] [--tag R]` | NFC 规范化递归正则检索（名称/标签/组件定义/实体类型/3D 包围盒，含剖切面 3D 平面相交过滤） |
| `skp_headless_export_obj` | `export-obj <file.skp> --folder <DIR>` | 临时目录完整暂存、全目标冲突与目录预检、`overwrite=true` 同卷备份/失败自动回滚的事务性无头三角化导出：Blender 就绪 `<name>.obj`（米、Y-up、处理镜像变换与继承材质/UV）、`<name>.mtl` + 内嵌贴图、`<name>_cameras.json`、`<name>_lights.json` 与 `<name>_sun.json` |
| `skp_headless_save_version` | `save-version <in.skp> <out.skp> --version V` | 无需开桌面软件即可转存旧版或当前版 SKP（统一别名解析支持 `latest`/`current`/`2021+`/`versionless`/`2026`/`2020`/`v2020`/`2018`/`8` 等），写后回读校验目标版本、禁止原位覆盖输入文件，并逐项汇报已执行与跳过项（如 API 14.0 跳过未使用材质清理） |

---

## 3. 桌面实时场景分流：建筑改版 vs 室内精装算量

上游 MCP 内置了室内精装 18 码标签体系（`FL-01`、`WL-01`、`SK-01`…），但**切勿盲目套用到所有项目**。开工先分流：

| 任务类型 | 标签与分组规范 | 首选工具集 |
| :--- | :--- | :--- |
| **既有 SKP 改版 / 公建方案 / 场地体块 / 异形构件** | **严格沿用原模型标签与楼层分组**，不强行新建 `FL-01` 等室内算量码；只守底线：**原始边面一律留在 `Untagged`，群组/组件挂标签，法线朝外一致** | 先用 `skp_headless_*` 盘点，桌面端用 `get_hierarchy`、`find_entities`、`inspect_entity`、`list_scenes`、`manage_scene`、`set_camera`、`set_visibility`、`capture_views`、`edit_material`、`fix_geometry`、`create_box` / `create_shape`、`run_ruby` |
| **室内精装从零建模 / 工程量清单（BOQ） / 室内审图** | 采用 `<CODE>-<NN> <规格说明>` 体系（一标签 = 一规格 = 一条清单项）；房间为无标签命名群组，跨楼层按楼层群组嵌套 | `setup_tags`、`create_room`、`insert_furniture` / `furnish_room`、`interior_takeoff`（支持 `by_room` 与 `compare_with`）、`check_design`、`create_scenes` |
| **三维转二维 CAD 图块 / 客户网页漫游** | 保持构件独立成组/组件并有清晰名称或标签 | `plan_symbols`（含 `ceiling: true` 与 `building: true`）、`elevation_symbols`、`export_web_walk` |

---

## 4. 桌面工具路由速查（避免滥用 `run_ruby`）

日常操作优先用专用工具，把 `run_ruby` 留给复杂曲面、布尔/放样或自定义批处理：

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
| **一次调用批量多视角审图/出序列图** | `capture_views` | 1–8 视角合并单次往返，默认 JPEG 提速省 token，支持单视角临时标签/阴影覆写并自动无损还原视口 |
| 材质贴图、透明度、强制清子面材质 | `edit_material` | 支持 `alpha`、`texture_path`、`texture_width_mm` 与 `clear_inner_face_materials: true` |
| 反面修复、阵列/镜像复制、炸开、无弹窗导 CAD | `fix_geometry` | `orient_faces` 闭环修复反面实体；`import_file` 自动关摘要弹窗并预警大坐标 |
| 模型体检与清理 | `check_model` / `purge_unused` | 交付前必跑，定位未编组裸面、裸面挂标签、反面实体、重叠重复件与超大贴图 |
| 安全保存与旧版 SKP 交付 | `save_model` / `skp_headless_save_version` | 自动建父目录、校验落盘字节数并回读 `.skp` 头版本；支持 `"2021"` / `"2020"` / `"2018"` 等 |
| 导出默认效果图底图（未指定 Blender 时） | `capture_views` / `export_png` | 导出定稿机位高清底图，交由当前宿主 Agent 原生生图能力（如 Antigravity 自带 Nano Banana）渲染 |
| 导出 Blender 渲染包（指定 Blender 时） | `skp_headless_export_obj` / `export_for_render` | 磁盘已定稿 `.skp` 可直接无头导出 OBJ/MTL/相机/灯光/`_sun.json` 送入 `scripts/blender_render.py`；桌面未保存修改走 `export_for_render` |

---

## 5. 建筑分析图在 SketchUp 中的操作规程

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

## 6. SketchUp Ruby API 实战避坑（使用 `run_ruby` 时必读）

1. **单位铁律**：专用 MCP 工具的长度输入全部为 **mm**；`run_ruby` 内 Ruby API 内部单位为 **英寸**，长度一律写 `3600.mm`、`3.6.m`，读回一律用 `.to_mm`，禁止裸数字。
2. **只读查询必传 `undo_step: false`**：`run_ruby` 默认 `undo_step: true`，纯查询/切视角脚本不关会塞满 Undo 栈并把 `model.modified?` 标脏。
3. **透明度属性在 `Material` 上不在 `Texture` 上**：读透明度用 `mat.alpha` / `mat.use_alpha?`，`texture.alpha?` 会抛 `NoMethodError`。
4. **`z = 0` 平面法线默认朝 `-Z`**：在地面绘制闭合面后 `pushpull` 前必须判断 `face.reverse! if face.normal.z < 0`，否则会往下挤出反面实体。
5. **编辑上下文陷阱**：用户双击进入某群组时，`model.active_entities` 不是顶层且坐标处于局部坐标系（需 `model.edit_transform`）。写脚本前核对 `active_edit_path`。
6. **macOS 中文名 NFD/NFC 陷阱**：`model.layers["名称"]` / `model.materials["名称"]` 为精确字节匹配，查找已有名称请按 `.unicode_normalize(:nfc)` 比较。
7. **组材质被子面遮盖**：SketchUp 中面级材质优先级高于组材质；给整组换材质无效时，用 `edit_material(..., clear_inner_face_materials: true)` 清理子面材质后再赋组材质。
8. **太阳钟时间（`ShadowTime`）陷阱**：SketchUp 将**当地太阳时**装在 `Time` 的 **UTC 字段**中（如北京时间 14:35 存为 `14:35 UTC`）。读取请用 `.utc`，写入请用 `Time.utc(y, m, d, hh, mm, ss)`，或直接使用 `set_shadow_info`。
9. **新建组件避坑**：在群组内建形再调用 `group.to_component`，不要向裸 `definitions.add` 填几何（易触发 deleted Entities 异常）；`add_faces_from_mesh` 须传三角形并手动柔化边线。

---

## 7. 建模与 L1–L4 分级验收

交付可编辑 `.skp` 或跨软件交接前，按以下四级门禁执行并如实汇报（未执行不写通过）：

- **L1 执行回执**：工具返回 `ok`，核对返回 `bounds_mm` 的位置与量级是否符合预期；建错立刻 `undo` 重做，不往错误几何上打补丁。
- **L2 模型健康（必跑 `check_model`）**：
  - 核查并清零本轮引入的 `raw_top_faces`（顶层裸面）、`raw_tagged`（原始边面挂标签）、`inside_out`（反面实体，可用 `fix_geometry(action="orient_faces")` 修正）、`duplicates`（同位重叠件）；
  - 复核 `mixed_orientation`、`heavy_textures`、`untagged_geometry`；正式交付前按需执行 `purge_unused` 瘦身。
  - 若为室内精装/算量任务，加跑 `check_design` 与 `interior_takeoff` 核对净高、门宽、碰撞与房面积差。
- **L3 落盘、无头回读与版本实测**：
  - 新文件或副本用 `save_model(path="/abs/new.skp")`（涉及旧版交付传 `version` 或用 `skp_headless_save_version`）；原位保存前先确认活动模型完整路径。
  - 在磁盘最终路径运行无头校验（推荐原生 Rust `skp_headless_info` 或 CLI `sketchup-mcp-rs audit --verify-sdk` / `scripts/skp_audit.py --verify-sdk`）核对文件头、实际版本、ZIP 容器完整性、PNG 缩略图全帧解码与 `SketchUpAPI.framework` 真实可读性（特别是 ≤2020 旧版二进制截断检测）：
    ```bash
    sketchup-mcp-rs audit "/abs/delivery.skp" --expected-version 2021+ --require-thumbnail --verify-sdk
    ```
  - 桌面端需要进一步逐层核对时，用 `open_model` 重开并抽查 `inspect_entity` 与各交付场景。
- **L4 多视角视觉交叉审查（`capture_views`）**：
  - 一次调用 `capture_views` 抓取总览轴测 + 分层平面 + 关键立面/剖面 + 本轮改造局部特写，肉眼排查反面发蓝发灰、穿模、悬空、贴图拉伸、文字/剖面错位及遮挡问题。
  - **默认出效果图（未指定 Blender 时）**：先用 `capture_views` 或 `export_png` 输出定稿机位的高清无遮挡底图，直接调用当前宿主 Agent 的原生生图/图生图能力（例如 Antigravity 自带的 Nano Banana / `image-generator`）以底图为几何参考渲染，出图后必须对照原底图核查体量、洞口与透视未被改形。
  - **指定 Blender 物理渲染**：仅当用户明确要求用 Blender 渲染、需要物理精准光影或交付 `.blend` 时，对已定稿 `.skp` 可直接调用无头 `skp_headless_export_obj`（或桌面未保存状态调用 `export_for_render`），交由 [blender_render.py](../scripts/blender_render.py) 自动读取 `_cameras.json`、`_lights.json`、`_sun.json` 并用 Apple Silicon Metal GPU 出图；见 [Blender 渲染指南](blender-render.md)。

已在 macOS Apple Silicon + SketchUp 2026（26.0.428，C API 14.0）+ SU MCP Bridge v1.10.0 + `sketchup-mcp-rs v2.0.0` 实测 534 万面 / 1,372 万边 / 112 场景超大型建筑模型无头热缓存秒读（`0.4 ms` 场景 / `0.2 ms` 结构树）、无头旧版转存、无头 OBJ 导出直通 Blender 5.3.0（Metal GPU，坐标误差 `0.00 mm`）及桌面实时双引擎联调。
