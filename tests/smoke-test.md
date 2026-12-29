# agent-creator-mac 回归与实机检查

## 自动回归

在仓库根目录运行。选择已安装项目依赖的 Python，确认 `cargo`、`rustfmt`、Node.js 和 Ruby 可在 `PATH` 中找到。

```sh
CARGO_BUILD_JOBS=2 python3 -B -m unittest discover -s tests -v
```

已缓存 Rust 依赖时，可在命令前加 `CARGO_NET_OFFLINE=true`。完整回归包含四个 Rust 工程的格式、单元与集成检查。Python 汇总按测试方法计数，每个 Rust 工程在 `RustCrateTest` 中各占一项。查看末尾的跳过数量和逐项原因。只运行 Rust 工程检查时使用以下命令。

```sh
python3 -B -m unittest discover -s tests -p 'test_rust_crates.py' -v
```

| 工程 | 目录 | 重点 |
| --- | --- | --- |
| ac-tools | `skills/agent-creator-mac/rust/ac-tools` | 图纸检查、转换回读、展板审计、交付版本记录 |
| cad-dxf-rs | `skills/agent-creator-mac/rust/cad-dxf-rs` | DXF、预览、参数校验、模拟桌面和转换进程 |
| photoshop-mcp-rs | `skills/agent-creator-mac/rust/photoshop-mcp-rs` | 排队取消、预览、离线审计和异常恢复 |
| sketchup-mcp-rs | `skills/agent-creator-mac/mcp/sketchup` | 文件读写、导出、场景、模拟桌面协议 |

- 测试实际调用原生程序时，首次使用会从当前仓库执行 `cargo build --locked`。测试按 Cargo 返回的可执行文件路径运行，支持 `CARGO_TARGET_DIR`。仅导入模块不会构建或安装。编译失败会报告错误，避免调用用户目录或 `dist` 中的旧程序。
- 缺少 Cargo 时，原生用例显示跳过，兼容脚本使用 Python 回退。可用 `AC_TOOLS_DISABLE=1` 或 `SKP_AUDIT_FORCE_PYTHON=1` 单独复测相应兼容脚本。需要额外依赖的用例会注明条件，包括 `ezdxf`、`psd-tools`、SketchUp API 和 Blender。
- `test_install.py` 以临时目录检查首次同步、更新、备份和模拟构建产物。客户端实际安装与重启验收另做。可先用 `./install.sh --dry-run` 核对预期差异，安装后按提示重编发生变化的原生程序。
- 每次验收记录仓库版本、命令、失败与跳过项。桌面应用的实际运算和显示效果需用独立副本确认。

## AutoCAD 与出图

记录客户端、AutoCAD 版本、图纸路径和单位。参照 [AutoCAD 操作](../skills/agent-creator-mac/references/autocad-operations.md)，用独立的公制测试图验证 [批量助手](../skills/agent-creator-mac/scripts/batch-task.lsp)。加载文件只定义函数，需向 `cadmac:run` 传入预期上下文、测试任务和变量设置。

| 步骤 | 预期结果 |
| --- | --- |
| 查询活动图纸、单位和空间 | 完整路径匹配，样图单位为毫米，当前空间符合任务 |
| 传入错误文件名或预先开启撤销组 | 返回 `CADMAC-REFUSED`，对象数和变量未变化 |
| 用测试任务绘制矩形、双孔、标注和中心线 | WCS 外形 100 × 60 mm，原生 Ø10 mm 圆心位于 `(25,30,0)`、`(75,30,0)`，原生标注测得孔距 50 mm，中文可读 |
| 在副本新增实体后触发 `(/ 1 0)` 或在测试用 `getstring` 按 Esc | 返回失败或取消，变量恢复且助手的撤销组关闭。确认最近操作后执行一次 `_.U` 并回读对象数 |
| 另存 DWG 并重开 | 实体类型、坐标、尺寸和图层一致，首次缩放前布局首屏正确 |
| 以 1:2 视口打印 PDF | DWG 和 PDF 标注均为 50 mm，纸面实测 25 mm。拼版缩至 80% 后实测 20 mm，应识别比例异常 |

用[无界面 DXF 指南](../skills/agent-creator-mac/references/headless-dxf.md)生成板件，回读一条闭合轮廓和四个 Ø10 mm 圆。另存副本将四孔改为 Ø12 mm，重开核对单位、四角、孔径和源件未变。另用含布局、块及中文路径的样本在真实 AcCoreConsole 验证版本、布局和实体回读。模拟转换测试覆盖失败时保留既有 DWG。

## 原生比较与 SketchUp 隔离测试

- `test_pdf_overlay.py` 自行构造 PDF。用 `ac-tools pdf-overlay a.pdf b.pdf controls.json 叠图` 及薄入口复核单页、仿射、多内容流、Form、裁剪、差异和线宽阈值。退出码 2 且 `ok=true` 表示已发布待复核报告，`ok=false` 表示本次失败。
- `ac-tools img-compare --reference a.png --candidate b.png --spec spec.json --align bbox --out 图像` 的校验见 `test_img_compare.py`。对照 `raw`、`aligned`、区域和标记点，检查无掩码时指标为空。PDF 与图像对比请使用不同目录。
- SketchUp 默认零 Node 直连 127.0.0.1:9876。自动化测试仅连接绑定在 `127.0.0.1:0` 的模拟桥，使用临时 HOME。原生流程不依赖 Node，旧代理对照测试及 Photoshop 的旧上游仍需要 Node。
- 比较启动延迟可执行 `python3 tests/benchmark_sketchup.py ~/.local/bin/sketchup-mcp-rs ~/.local/share/sketchup-mcp/server/index.mjs`。此命令仅为对照旧版本而调用已安装的 Node。交替执行 11 轮，首轮预热不计入。启动至工具列表中位数 195.2 → 13.9 ms，约 14.1 倍。800 线段 PDF 的叠图约 26.2 倍，4000 × 3000 图像对比约 9.36 倍。详见 [基准条件](../README.md#本机实测)。

## SketchUp 与 Blender

- 用两层建筑副本测试场景切换和标签可见性，核对隐藏父文件夹、相机、构件层级和贴图。尝试导出至已有 OBJ、MTL 或贴图位置，按覆盖选项核验原件保护。
- 按[渲染指南](../skills/agent-creator-mac/references/blender-render.md)用当前模型导出 OBJ、材质和相机，在独立进程核对单位、朝向和构件位置。模拟隔墙移动、家具串层和上下游版本不一致，复核图纸、模型与房间表。
- `test_blender_reference.py` 用 `BLENDER_EXE` 定位程序，`test_blender_handoff.py` 和渲染脚本用 `BLENDER_BIN`。工具列表按实际检出版本查询。单独运行后台交付测试可验证追加、显式替换、插件状态和只读查询。

```sh
skill_dir="$PWD/skills/agent-creator-mac"
runner="$skill_dir/blender-skills/blender-core/scripts/run_in_blender.py"
python3 -B "$runner" --list
python3 -B "$skill_dir/scripts/blender_render.py" --self-test
python3 -B tests/test_blender_reference.py
/Applications/Blender.app/Contents/MacOS/Blender -b --factory-startup --disable-autoexec \
  --python-exit-code 1 --python tests/blender_delivery.py
```

渲染自检应返回 `SELF_TEST_OK`。只装有 `bpy` 时，可用 `python3 -I tests/blender_delivery.py`，其中需要独立 Blender 可执行文件的检查会跳过。实时桥接按 [MCP 指南](../skills/agent-creator-mac/references/blender-mcp.md)单独验证协议、目标场景和替换后的连接。

## Photoshop 与交付回执

- 代理自动测试使用模拟上游，检查取消后不再派发排队编辑、在途通知编号正确、取图失败不重放，以及慢查询期间仍能离线审计。在真实 Photoshop 用副本重开终稿、试改文字并检查导出画面。
- 用独立应有文字清单验证 PSD 与 PSB。检查零填充无效果文字不计覆盖，带描边等效果的文字按画面复核。用损坏副本验证截断的 Raw、RLE 以及无效或长度错误的 ZIP 合成图会被拒绝。详见[展板复核](../skills/agent-creator-mac/references/photoshop-mcp.md)。
- 按[版本记录](../skills/agent-creator-mac/references/delivery-review.md)登记不同子目录下的成果。移动项目后应继续匹配，改动或删除成果应报告差异。同一文件的硬链接和符号链接不能重复登记。核验外部回执时可传 `verify 回执.json --root 项目目录`，检查引用文件的实际路径都位于指定目录中。
