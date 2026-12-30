# SKP 到 Blender 导入、实时 MCP 控制与渲染

按[渲染路线](pipeline-handoff.md#渲染路线)选择方法。用户未指定软件时，连续机位、材质迭代、几何一致性和精确光照都可直接采用三维流程。单张氛围图可用原生生图或图生图。

批量渲染使用 [blender_render.py](../scripts/blender_render.py)。需要观察桌面实时改动时用 `blender` MCP。通用建模、材质、动画与 QA 见 [blender-core](../blender-skills/blender-core/SKILL.md)。相机、灯光和陈设见[建筑与室内参考库](../blender-library/index.md)。按照片复刻时选[实物比对](../blender-workbench/SKILL.md)或[空间尺寸核对](../blender-reference-scene/SKILL.md)。

## 1. 本地 MCP 环境与防冲突配置

SketchUp 桥用 9876，桌面 Blender 桥用 9877，可选 Blender Lab 独立会话用 9878。安装、协议检查、端口冲突和回退见 [Blender MCP](blender-mcp.md)。后台出图无需启动这些服务。

## 2. 从 SKP 导出中间文件

- **按源件选择导出方式**。已保存的定稿用 `skp_headless_export_obj`，桌面未保存的修改用 `export_for_render`，先核对当前模型路径。使用 `blender_render.py` 时，桌面导出可设 `blender_script: false` 和 `export_sun: true`。核对米制 Y-up OBJ、MTL、贴图、相机、灯光和日光文件。需要双面时可传 `doublesided_faces: true`，交付模型的反面仍需修正。
- **未注册 SketchUp MCP**。可通过本机 `sketchup-mcp-rs` 的标准输入输出调用 `export_for_render`，或在 SketchUp 里手动导出。若直接请求 Ruby 桥，使用新的空目录，按返回值另外保存相机和灯光 JSON，并核对材质、贴图与日光数据。Ruby 桥本身不提供 Rust 入口的整包预检与回滚。
- **避坑要点**：
  - **不要导出 `.dae`（Collada）**：Blender 5.0 起已永久移除原生 Collada 导入器；SketchUp ASCII FBX 亦无法在 Blender 读取。
  - 数百 MB 级大模型（如 300 MB+ 建筑组团）导出 OBJ 耗时 3–5 分钟，须将 `SKETCHUP_MCP_TIMEOUT` 设至 `300–600` 秒。

## 3. 路由：Live MCP 控制 vs 无界面脚本

| 场景 | 首选路线 | 说明 |
|---|---|---|
| 需要实时看桌面 Blender 视口、交互调相机/灯光/材质 | **Live MCP**（`blender` MCP） | 先确认 Blender 已打开且监听 `9877`；用 `get_scene_info` / `execute_blender_code` / `look` 操作并看图 |
| 大体量 OBJ 初次导入、批量多机位出图、无人值守后台渲染 | **无界面 CLI**（[blender_render.py](../scripts/blender_render.py)） | 自动启用 Apple Silicon `METAL` GPU Cycles、修补 OBJ 材质、保存 `.blend` 并输出 PNG |

- **Live MCP 调用共享脚本（推荐，零重复代码）**：在 `execute_blender_code` 内可直接导入 `blender_render` 把模型拉进当前桌面窗口，或实时调当前打开的场景：
  ```python
  import sys; sys.path.insert(0, "<skill_dir>/scripts")  # 换成本技能目录的绝对路径
  import blender_render
  # 导入到当前桌面窗口并保存 .blend：
  blender_render.run("/path/to/model.obj", save_blend="/path/to/scene.blend")
  # 或直接对桌面已打开场景切换鸟瞰/调日光并渲染：
  blender_render.run(camera="birdseye", sun_elevation=24, output="/path/to/out.png")
  ```
  Live 中导入 OBJ、glTF、FBX 或 USD 默认追加到当前场景。单独查询当前场景用 `blender_render.run(info=True)`，查询指定文件会在独立后台进程读取。`replace_scene` 只接受 Python 布尔值，不能传字符串。只有任务明确要求替换当前工程且已妥善保存工作时，才传 `replace_scene=True`。Live 中打开另一份 .blend 也需要这一参数。替换场景相当于用 **文件 → 新建** 打开空文件。未保存的场景数据会丢失，但偏好设置和已启用的插件保持不变，MCP 连接不会中断。

  每次 `execute_blender_code` 都在新命名空间执行，按需 `import`；改过脚本文件后加 `importlib.reload(blender_render)`；调 `look` 检查视口结果。

## 4. 无界面控制命令（`blender_render.py`）

支持 `.obj`（自动读同目录 `*_cameras.json` / `*_lights.json` / `*_sun.json` 同步 SketchUp 相机、灯位与太阳高度角/方位角，修补 `Kd` sRGB→线性色值、修正 `Roughness=1.0` 与透明玻璃/水体 `Thin Wall`）、`.glb`/`.gltf`、`.fbx`、`.usd`/`.usdz` 与 `.blend`：

```bash
# 1) 首次导入 OBJ，保存 .blend 并用 Cycles Metal GPU 出图
python3 "$skill_dir/scripts/blender_render.py" "/path/to/model.obj" \
  --save-blend "/path/to/scene.blend" -o "/path/to/render.png" --samples 64 --width 1600

# 2) 基于 .blend 快速切换机位/日光/引擎出图（免重读大 OBJ）
python3 "$skill_dir/scripts/blender_render.py" "/path/to/scene.blend" \
  --camera birdseye -o "/path/to/birdseye.png" --samples 64 --width 1600

python3 "$skill_dir/scripts/blender_render.py" "/path/to/scene.blend" \
  --eye "53,40,1.8" --target "25,51,5.0" --fov 46 \
  --sun-elevation 24 --sun-rotation 55 -o "/path/to/courtyard.png" --samples 64 --width 1600
```

- OBJ 同名的配套文件可以省略。显式传入 `--cameras`、`--lights` 或 `--sun` 时，路径必须指向已有的普通文件。远距正交和透视机位会按场景八个包围盒角点的最大深度扩展远裁切，保留更大的原值。特写会根据模型距相机的深度调近裁切面，保留已有的更小近裁切值。
- 常用参数：`--info`、`--camera <名称|auto|birdseye>`、`--sun <sun.json>`、`--engine CYCLES|BLENDER_EEVEE`、`--samples`、`--width` / `--height`、`--exposure`、`--sky-strength`、`--no-sky`。显式传入 `--sun-elevation` / `--sun-rotation` 时覆盖 `_sun.json`。
- 若需桌面人工继续调整，运行 `open -a Blender /path/to/scene.blend`；启动后用 `get_addon_status` 核对协议与端口，再用 `get_scene_info` 确认场景。

另存的场景用 `.blend`，渲染图用 `.png`。两个输出都与原件分开，也不能把其中一个文件当作另一个的目录。同时请求两份输出时，先在暂存目录完成渲染，工程保存成功后再发布 PNG。若渲染中目标发生变化，请先核对文件再重试。渲染目标与当前场景使用的外部图片重名时，请另取输出文件名，避免替换贴图。序列帧与 UDIM 贴图另核具体文件。用户要求原位更新已有 Blender 工程时，明确指定同一 `--save-blend` 目标并加 `--allow-in-place`，Live 对应 `allow_in_place=True`。不要用此参数覆盖导入的模型文件。`--info` 仅用于查询。

`--width` 和 `--height` 指最终像素。新导入的相机按导出清单排序，遇到同名相机时优先使用本次导入的机位。Live 追加默认保留当前场景设置，显式指定 `sun` 或日光角度时才调整天空，原 World 保留以便恢复。

自动取景和远裁切会按参与渲染的视图层、集合、实例及修饰器开关估计范围，测量后恢复原视口设置。鸟瞰取景会忽略相机不可见的辅助体、裸线框和无面的路径。若几何节点用 `Is Viewport` 单独生成渲染几何，建议检查一次实际出图的边缘，必要时手动指定机位。

输出 PNG 时，指定相机名、`birdseye` 或 `--eye` 和 `--target` 会临时跳过视频轨和时间线切机标记，出图后恢复。已有剪辑的工程按默认 `auto` 渲染时会保留原剪辑。

## 5. 验收核对与全套子技能路由

- 自检：`python3 "$skill_dir/scripts/blender_render.py" --self-test` 返回 `SELF_TEST_OK`。Blender 不在默认位置时，设 `BLENDER_BIN` 为其可执行文件。
- 数据回读：核对 `BLENDER_OK:` JSON（网格/材质/相机/边界框/是否命中 `METAL`）或 Live `get_scene_info` / `blender-skills/blender-core/scripts/env_report.py`。
- 视觉检查：Live 模式用 `look`，批量出图确认进程成功后查看本轮 PNG 和目标部位裁图。几何、法线、UV 和贴图另外做[资产检查](../blender-skills/blender-asset-qa/SKILL.md)。
- 需要细分任务（如 `blender-pbr-materials`、`blender-lighting-lookdev`、`blender-time-of-day`、`blender-geometry-nodes`、`blender-rendering` 等）时，从 [blender-core](../blender-skills/blender-core/SKILL.md) 按表路由加载对应子技能；运行其内置脚本时以 `<skill_dir>/blender-skills` 作为 `<skills_dir>`（目录约定见[客户端配置](client-setup.md#技能目录)）。
