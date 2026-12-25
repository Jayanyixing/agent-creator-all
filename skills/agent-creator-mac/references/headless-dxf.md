# 用 cad-dxf MCP 处理 DXF、无界面 DWG 与 AutoCAD 桌面实时桥接

本技能内置的 [mcp/autocad/](../mcp/autocad/) 基于 [id0o0bi/autocad-mcp](https://github.com/id0o0bi/autocad-mcp)（MIT）扩展为 **macOS 三引擎统一 MCP**（注册名统一为 `cad-dxf`），共提供 13 个工具：

| 引擎 | 工具 | 用途 |
| :--- | :--- | :--- |
| 文件引擎（`ezdxf`） | `drawing_summary`、`drawing_run`、`drawing_preview` | 隔离子进程防卡死 + 只读缓存 + 原子写入；读取 PaperSpace 布局/图层详表/外参/代理实体/审计；导出白纸高对比度 PNG/SVG 预览 |
| 无界面内核（`AcCoreConsole`） | `autocad_status`、`autocad_accoreconsole_switches`、`autocad_run_lisp`、`autocad_convert` | 原生兼容 macOS AutoCAD `AcCoreConsole`（UTF-8、`stderr` 合并、无 `(vl-load-com)`、`cwd` 日志隔离、相对 XREF/CTB 同级挂载、`/readonly` 回读校验与原子替换） |
| 桌面实时桥接（`AcMcpBridge`） | `autocad_live_status`、`autocad_live_documents`、`autocad_live_doc_info`、`autocad_live_get_selection`、`autocad_live_run_lisp`、`autocad_live_snapshot` | 通过原生 ARM64 CRX 插件与本地 Unix Domain Socket 直连运行中的 AutoCAD for Mac，支持多标签管理、无损读取画布选区、单步 `Cmd+Z` 撤销组执行完整命令与实时快照 |

> 若仍在使用未更新的上游 `id0o0bi/autocad-mcp`（仅 Windows `accoreconsole.exe`），DXF→DWG 仍可调用独立脚本 [dxf_to_dwg.py](../scripts/dxf_to_dwg.py)。

## 按文件无界面工作

1. 新图确认实际单位、原点、尺寸和所需版本。旧图先用 `drawing_summary(path=绝对路径)` 读取版本、单位、ModelSpace/PaperSpace 布局、图层详表（颜色/线宽/开关/冻结/锁定）、XREF 外参、`ACAD_PROXY_ENTITY` 预警及范围（超大 DXF 可设 `compute_extents=False` 提速，需体检时设 `include_audit=True`）。
2. 用 `drawing_run` 在隔离 Worker 中执行 Python（带 `timeout` 超时熔断与原子保存）。作用域已有 `doc`、`msp`、`ezdxf` 和 `emit`。`path` 为空创建新图；编辑时 `path` 指原 DXF、`save_as` 指结果路径；只读查询省略 `save_as`。
3. 改图后用 `drawing_summary` 回读几何，并用 `drawing_preview(path=..., layout="Model" 或布局名, mono=False/True)` 输出白纸高对比度 PNG/SVG 预览做视觉自查（自动重映射黑底 ACI 颜色，不改动源 DXF）。
4. 规则 DXF 交付原生 DWG、或将客户 DWG 转为 DXF 供分析时，直接调用 `autocad_convert(input_path, output_path, version="2018", verify=True)`（或独立 CLI `python3 "$skill_dir/scripts/dxf_to_dwg.py" <输入.dxf> <输出.dwg>`）。两套路径都会在临时纯 ASCII 目录隔离 `.log`、挂载同级外参/CTB、以 `/readonly` 模式核对 `INSUNITS`、布局列表、总实体数和模型实体数，全部一致后才原子替换目标文件。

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

## 实时连接 AutoCAD 桌面端（`autocad_live_*`）

- **查状态或拉起**：`autocad_live_status(auto_launch=True)` 可在后台以 `acadiso.dwt` 拉起 AutoCAD 并等待桥接就绪（不抢焦点）。
- **切标签/开图**：`autocad_live_documents(action="list"|"open"|"new"|"activate"|"close", ...)`。
- **读图与选区**：`autocad_live_doc_info()` 一次回读当前活动图的全部布局、图层、图元计数、块与外参；`autocad_live_get_selection()` 通过原生 `acedSSGetFirst` 无损读取用户当前在画布上框选的实体，不会清空蓝框高亮。
- **执行改图**：`autocad_live_run_lisp(code, undo_group=True)` 在 AutoCAD 真实命令纤程执行多行 AutoLISP 与原生命令，通过 C++ 原生 `_acmcp_report` 回调返回完整 UTF-8/JSON 结果，且整次调用合并为单个撤销组（一次 `Cmd+Z` 撤回，零 `EXECUTEFUNCTION` 撤销栈污染）；纯查询/高速 `entmake` 可设 `fast=True`（勿在 `fast=True` 内调 `(command ...)`）。
- **视觉快照**：`autocad_live_snapshot(mode="dxf_preview")` 无损导出白纸预览图（不改活动图保存状态，无需录屏权限）；`mode="window"` 直接截取 AutoCAD 实时窗口（需 macOS 屏幕录制权限）。

## DWG 只读取图供汇报排版

当客户同时给出原 DWG、天正 T3 版和单独平立剖时，可用 `autocad_convert(input_path=原DWG, output_path=临时DXF, version="R2018")` 或 `autocad_run_lisp(..., readonly=True)` 在临时目录转出 DXF 并核对边界、实体和图层。优先用能读出墙、门窗及楼梯的版本做 PPT 图件；保留原件，不交付中间 DXF。原 DWG 或立剖中若出现 `ACAD_PROXY_ENTITY`，且转换后无法读取它们的标高或尺寸，不要猜抄；用简短图注说明比例限制，把未复原的标注范围记入备注。做无标注底图加可编辑图例时，从同版 DXF 回读 `MTEXT` 的名称和插入点，按渲染视口、裁边偏移和 PPT 中的等比缩放换算标记。逐个检查标记贴着对应空间；同名房间可能有多处，不要只标第一处，更不要按图形猜名。

## 首次配置 MCP 与桌面桥接

技能已内置完整源码在 `<skill_dir>/mcp/autocad/`（执行 `./install.sh` 更新技能时会保留其中的 `.venv`）。需要 `uv`、Python 3.12+；启用桌面实时桥接还需 macOS Xcode Command Line Tools（`clang++`）与 AutoCAD for Mac（已在 AutoCAD 2027 Apple Silicon 实测）。

```bash
cd "$skill_dir/mcp/autocad"
uv venv --python 3.12
uv pip install --python .venv/bin/python -r requirements.txt

# 可选（强烈推荐）：编译并安装 AutoCAD 桌面原生实时桥接插件到
# ~/Library/Application Support/Autodesk/ApplicationAddins/AcMcpBridge.bundle
./bridge/build_and_install.sh
```

随后按[客户端配置](client-setup.md#mcp-注册)把 `cad-dxf` 注册到 Codex、Claude Code、Antigravity、Gemini CLI 或 Hermes，填入 `"$skill_dir/mcp/autocad/.venv/bin/python"` 和 `"$skill_dir/mcp/autocad/server.py"` 的绝对路径。

注册后重启或重载 MCP，调用 `autocad_status` 验证：
- `headless.available` 为 `true` → macOS 无界面 `AcCoreConsole` 已就绪；
- `live_desktop.bundle_installed` 为 `true`，打开任意 AutoCAD 图纸后 `live_desktop.connected` 为 `true` → 实时桌面桥接已就绪。

若日后升级到更高版本的 AutoCAD for Mac，只需重跑一次 `./bridge/build_and_install.sh` 即可重新链接对应版本的 `libaccore.dylib` / `libacdb.dylib`。
