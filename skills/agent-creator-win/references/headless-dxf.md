# 用 cad-dxf MCP 处理 DXF、无界面 DWG 与 AutoCAD 桌面实时桥接

本技能内置原生 Rust **macOS 三引擎统一 MCP**（[rust/cad-dxf-rs/](../rust/cad-dxf-rs/)，`cad-dxf-rs`，安装至 `~/.local/bin/cad-dxf-rs`，注册名统一为 `cad-dxf`），在 [id0o0bi/autocad-mcp](https://github.com/id0o0bi/autocad-mcp)（MIT）的接口契约上实现 13 个工具并大幅提速：

| 引擎 | 工具 | 用途与实测性能 |
| :--- | :--- | :--- |
| 纯 Rust DXF 文件与渲染引擎 + 懒加载 `ezdxf` Worker | `drawing_summary`、`drawing_preview`、`drawing_run` | `drawing_summary`（纯 Rust 流式解析 + LRU 缓存，1,191 图元建筑图 **3.9 ms / 62.7x**）与 `drawing_preview`（纯 Rust `tiny-skia` 白纸 PNG **28.5 ms / 32.7x**、SVG **6.4 ms**，零 `matplotlib`）；仅用户任意 Python `ezdxf` 代码（`drawing_run`）懒加载隔离子进程 Worker（`mcp/autocad/drawings.py`）并强制进程组超时熔断与原子保存 |
| 无界面内核（原生 Rust `AcCoreConsole` 封装） | `autocad_status`、`autocad_accoreconsole_switches`、`autocad_run_lisp`、`autocad_convert` | 原生兼容 macOS AutoCAD `AcCoreConsole`（UTF-8、`stderr` 合并、无 `(vl-load-com)`、`cwd` 日志隔离、相对 XREF/CTB 同级挂载、`/readonly` 回读校验、别名/目录预检与原子替换） |
| 桌面实时桥接（原生 Unix Socket + `AcMcpBridge`） | `autocad_live_status`、`autocad_live_documents`、`autocad_live_doc_info`、`autocad_live_get_selection`、`autocad_live_run_lisp`、`autocad_live_snapshot` | 通过原生 Unix Domain Socket 直连 AutoCAD 宿主内 ARM64 CRX 插件 `AcMcpBridge.bundle`，支持多标签管理、无损读取画布选区、单步 `Cmd+Z` 撤销组与高速白纸快照 |

> 独立 CLI 场景可直接调用 `ac-tools dxf-to-dwg`（或兼容脚本 [dxf_to_dwg.py](../scripts/dxf_to_dwg.py)）以及 `cad-dxf-rs summary|preview|status`。

## 按文件无界面工作

1. 新图确认实际单位、原点、尺寸和所需版本。旧图先用 `drawing_summary(path=绝对路径)` 读取版本、单位、ModelSpace/PaperSpace 布局、图层详表（颜色/线宽/开关/冻结/锁定）、XREF 外参、`ACAD_PROXY_ENTITY` 预警及范围（超大 DXF 可设 `compute_extents=False` 提速，需体检时设 `include_audit=True`）。
2. 用 `drawing_run` 在隔离 Worker 中执行 Python（带 `timeout` 超时熔断与原子保存）。作用域已有 `doc`、`msp`、`ezdxf` 和 `emit`。超时会终止本次工作进程组，主动脱离该组的进程仍可能运行。重试前先核实输出。`path` 为空创建新图；编辑时 `path` 指原 DXF、`save_as` 指结果路径；只读查询省略 `save_as`。
3. 改图后用 `drawing_summary` 回读几何，并用 `drawing_preview(path=..., layout="Model" 或布局名, mono=False/True)` 输出白纸高对比度 PNG/SVG 预览做视觉自查（自动重映射黑底 ACI 颜色，不改动源 DXF）。
4. DXF 与 DWG 互转可用 `autocad_convert(input_path, output_path, version="2018", verify=True)`。从 DXF 输出 DWG 也可用 `ac-tools dxf-to-dwg 输入.dxf 输出.dwg` 或 `python3 "$skill_dir/scripts/dxf_to_dwg.py" 输入.dxf 输出.dwg`。临时目录隔离日志，启用核验时会用 `/readonly` 回读，核对单位、布局、总实体数和模型空间实体数，通过后再原子替换目标。

独立命令行入口在另存和回读时临时链接输入旁的 DWG、DXF、CTB 和 STB 普通文件。隐藏项、链接、目录、源件、旧目标及其别名和暂存保留名不参与。需要子目录、字体或其他外参时，可使用 MCP 路线并在原生应用重开核对。核验通过表示回读项目一致，外参加载和打印样式效果还需查看实际图纸。

DXF 输出版本可用 `R12`、`R2010` 或 `2010` 等受支持的写法，未知版本会在执行前报错。`verify=true` 时，降版后另读最终暂存文件并比对单位、布局、实体分类、可见性、显式颜色和已用图案线型的比例等属性。对不能等价保存的轮廓或不兼容属性，先留住旧目标并报告差异。可用脚本在副本中转换有问题的实体后重试。结构检查不等于打印效果一致。

MCP 布尔值和索引按工具定义传入，字符串不能代替布尔值或整数。显式超时按整数秒设置，范围 1–3600。只读摘要超时会停止等待，正在进行的只读 I/O 可能稍后结束。写入超时先回读，切勿自动重复写入。

下面的 `code` 示例对应一张 120 × 80 mm 的板和四个 Ø10 mm 的孔。调用 `drawing_run` 时另传 `save_as` 为实际输出路径。

```python
doc.units = ezdxf.units.MM
for name in ("OUTLINE", "HOLES"):
    doc.layers.new(name)
msp.add_lwpolyline([(0, 0), (120, 0), (120, 80), (0, 80)], close=True,
                   dxfattribs={"layer": "OUTLINE"})
for x, y in [(20, 20), (100, 20), (20, 60), (100, 60)]:
    msp.add_circle((x, y), 5, dxfattribs={"layer": "HOLES"})
```

## 不完整结果的复核

多行块属性会拼接分段文字并保留显式换行。遇到无法完整表达的属性格式，`drawing_preview` 会返回 `incomplete: true`，可按 `warnings` 中的实体句柄定位原件核对。

查看 `drawing_summary` 与 `drawing_preview` 各自的 `incomplete` 和 `warnings`。即使 `ok=true`，也可能有递归块、深度过大、展开量超限、近似表达的多重引线或不支持的视口。不要把部分范围用于定位、缩放或出图，也不要仅凭预览为空判断原图为空。

- 按警告中的块名、父块和布局定位。可用 `drawing_run` 只读查询，或用 ezdxf、AutoCAD 原生回读和分区出图交叉核实。无需先尝试专用工具才能写脚本。
- 规则阵列的范围可以按首个实例与行列偏移极值计算，预览逐实例展开。复杂阵列核实方向、行列数、间距和末端实例。超大图先缩小范围，避免一次性展开所有实例。
- 发现循环引用时报告受影响的块，不把缺失部分当作已验收。需要实时读写时见[桌面操作](autocad-operations.md#autocad-桌面操作)。

## 实时连接 AutoCAD 桌面端（`autocad_live_*`）

- **查状态或拉起**：`autocad_live_status(auto_launch=True)` 可在后台以 `acadiso.dwt` 拉起 AutoCAD 并等待桥接就绪（不抢焦点）。
- **切标签/开图**：`autocad_live_documents(action="list"|"open"|"new"|"activate"|"close", ...)`。
- **读图与选区**：`autocad_live_doc_info()` 一次回读当前活动图的全部布局、图层、图元计数、块与外参；`autocad_live_get_selection()` 通过原生 `acedSSGetFirst` 无损读取用户当前在画布上框选的实体，不会清空蓝框高亮。
- **批量任务**。调用 `cadmac:run` 时用普通模式并设 `undo_group=false`，避免嵌套撤销组。快速模式不会自动建立撤销组。
- **执行改图**：`autocad_live_run_lisp(code, undo_group=True)` 在 AutoCAD 真实命令纤程执行多行 AutoLISP 与原生命令，通过 C++ 原生 `_acmcp_report` 回调返回完整 UTF-8/JSON 结果，且整次调用合并为单个撤销组（一次 `Cmd+Z` 撤回，零 `EXECUTEFUNCTION` 撤销栈污染）；纯查询/高速 `entmake` 可设 `fast=True`（勿在 `fast=True` 内调 `(command ...)`）。
- **视觉快照**：`autocad_live_snapshot(mode="dxf_preview")` 无损导出白纸预览图（不改活动图保存状态，无需录屏权限）；`mode="window"` 直接截取 AutoCAD 实时窗口（需 macOS 屏幕录制权限）。

## DWG 只读取图供汇报排版

当客户同时给出原 DWG、天正 T3 版和单独平立剖时，可用 `autocad_convert(input_path=原DWG, output_path=临时DXF, version="R2018")` 或 `autocad_run_lisp(..., readonly=True)` 在临时目录转出 DXF 并核对边界、实体和图层。优先用能读出墙、门窗及楼梯的版本做 PPT 图件；保留原件，不交付中间 DXF。原 DWG 或立剖中若出现 `ACAD_PROXY_ENTITY`，且转换后无法读取它们的标高或尺寸，不要猜抄；用简短图注说明比例限制，把未复原的标注范围记入备注。做无标注底图加可编辑图例时，从同版 DXF 回读 `MTEXT` 的名称和插入点，按渲染视口、裁边偏移和 PPT 中的等比缩放换算标记。逐个检查标记贴着对应空间；同名房间可能有多处，不要只标第一处，更不要按图形猜名。

## 首次配置 MCP 与桌面桥接

技能已内置完整 Rust 引擎源码（`<skill_dir>/rust/cad-dxf-rs/`）与宿主桥接/Worker 源码（`<skill_dir>/mcp/autocad/`，执行 `./install.sh` 时保留 `.venv`、`target/`、`dist/`）：

```bash
# 1. 编译并安装原生 Rust MCP（~/.local/bin/cad-dxf-rs）
bash "$skill_dir/rust/cad-dxf-rs/build_and_install.sh"

# 2. 为 drawing_run 准备 Python ezdxf Worker 环境（仅调用 drawing_run 时懒加载）
cd "$skill_dir/mcp/autocad"
uv venv --python 3.12
uv pip install --python .venv/bin/python -r requirements.txt

# 3. 可选（强烈推荐）：编译并安装 AutoCAD 宿主原生 ARM64 CRX 桌面桥接插件到
# ~/Library/Application Support/Autodesk/ApplicationAddins/AcMcpBridge.bundle
./bridge/build_and_install.sh
```

随后按[客户端配置](client-setup.md#mcp-注册)把 `cad-dxf` 注册到各客户端，将 `command` 指向 `~/.local/bin/cad-dxf-rs`，并按需设置 `CAD_DRAWING_PYTHON` 与 `CAD_DRAWINGS_PY`。

注册后重启或重载 MCP，调用 `autocad_status` 验证：
- `headless.available` 为 `true` → macOS 无界面 `AcCoreConsole` 已就绪；
- `live_desktop.bundle_installed` 为 `true`，打开任意 AutoCAD 图纸后 `live_desktop.connected` 为 `true` → 实时桌面桥接已就绪。

若日后升级到更高版本的 AutoCAD for Mac，只需重跑一次 `./bridge/build_and_install.sh` 即可重新链接对应版本的 `libaccore.dylib` / `libacdb.dylib`。
