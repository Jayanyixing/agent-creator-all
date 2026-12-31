# Photoshop 展板制作与逐步看图

按当前任务书、反馈和定稿图模确定可调整的内容。构图探索先做代表性样板，重复修改可批量处理，定稿逐板核验。只审查文件时直接做离线检查，除非需要查看实际画面或核对可编辑性。

## 开工前

- 核对幅面、方向、张数、分辨率、色彩、出图比例、指定图种与原文件格式。确认哪些位置要留给手绘、照片或署名，区分盲审留空与可见填写栏。先用已知尺寸判断能否放下，图纸缩放后按实测标比例。
- 列出每板主题、主图、必备图纸、分析图和应有的文字。对照任务书查遗漏，检查同一张图是否跨板重复。各板共享字体层级、主题色和线型，构图随内容改变。
- 将参考图和本案素材并排看。找出第一眼看到的内容、主图占比、视角、疏密、字图关系、裁切与融边方法。参考图只提供排版依据。若视角看不出改造节点，先换机位或重出图。
- 明确最新图纸、模型和客户批准版本分别控制哪些内容。检查门窗、柱、楼梯、屋顶、道路、停车数量、指北方向和指标。技术图按约定取自同版 CAD 或模型，指定 AutoCAD 时用原生出图。依照[图模交接](pipeline-handoff.md)核比例，渲染不擅改几何。

## 边做边看边改

1. 实时编辑前用 `photoshop_ping` 和 `photoshop_get_state` 确认连接与目标。多文档用 `photoshop_list_documents` 核对完整路径和 ID。原生工具传入目标 `document_id`，JSX 执行前核对活动文档。已有作品先看原版。
2. 新构图先试主图、标题和图纸占位。涉及构图取舍、蒙版边界、替换素材或难以回退的改动，按视觉决策点回看。可组合原生工具、JSX 和其他能保留编辑结构的做法。
3. 已定模板的字号、图例、对齐等同类操作可批量执行。先在副本验证代表性样板，记录目标文档和图层，保留恢复路径。跨板时逐份核对 ID，遇到不匹配、越界或回执不明先停止相关写入。样板验证可自行完成，用户要求确认时再等待。
4. 批量完成后逐板看整图和受影响的原尺寸局部。留出相邻图名、边线和图例，检查断行、遮挡、越界及无关区域变化。发现问题只修相关图层，再看同一区域。
5. 可用 `photoshop_inspect_canvas` 独立回看。没有自动回图时用 `photoshop_get_preview` 或在临时副本裁图。回图失败时先查状态，再单独取图，避免重复编辑。未见实际画面时不声称视觉验收通过。

### 分阶段看什么

| 阶段 | 看图后的判断和修改 |
| --- | --- |
| 主图与构图 | 缩小整板，第一眼能找到设计主体和改造位置吗？主次不清先改图幅、镜头和层级。参考需要错落拼贴时，避免等宽卡片、机械横带和生硬贴图，保持关键边线对齐。 |
| 内容与分析 | 每张图回答一个具体问题。缺内容就补有依据的节点、剖面、场地或使用分析。撤掉重复裁图、近似鸟瞰和换标题的同类分析。按[分析图规范](pipeline-handoff.md#建筑分析图制作规范)把现状问题、设计策略和节点落回总平，沿实际出入口走查流线。 |
| 技术图与文字 | 按成品尺度看主次，再看 100% 局部。检查轴号、尺寸、标高、线宽、遮挡、图例、比例尺、引线和图名归属。查清楼层关系、色块越界、蒙版硬边、字体替换、断字和乱码。 |
| 全套并排 | 按相同缩放比例并排看。对照主题、字重、留白和色彩，逐张说清新增信息。局部过挤先去重复，再调整图幅。资料不足时保留合理留白。 |

默认只保留必要图名、空间名称、轴号、尺寸、标高、比例及图例。明确要求的设计说明或署名安排正式可读的位置。去掉装饰编号、无关英文副题、来源提示、页脚规格、内部注释和重复图注，同时检查置入素材自带文字。保留必要的合规署名和按要求制作的审阅水印。

### 取图参数

| 需求 | 使用方法 |
| --- | --- |
| 编辑后自动回看 | 支持的编辑工具默认 `feedback="auto"`。整图为长边最多 1536 px 的 JPEG。大画布上的小图层还会返回原尺寸 PNG。查询、保存和关闭通常不回图。 |
| 单独看画面 | `photoshop_inspect_canvas` 需要当前活动文档正整数 ID。`feedback` 可选 `overview`、`detail`、`both`。只读脚本没有历史变化时，单独调用取图。 |
| 离线审计 PSD | `photoshop_audit_psd`（`readOnlyHint: true`）直接调用 `ac-tools psd-audit` 检查磁盘 PSD/PSB 的分组、图层、0 透明度、隐藏/占位文字与 `--expected-text` 清单，**无需打开 Photoshop 或启动 Node**。合成图的 RLE 数据会逐行核对解码长度，具体显示效果仍须重开复核。 |
| 看指定区域 | `focus_rect=[左,上,宽,高]` 以原稿左上角为原点，宽高各 1 至 1536 px。看边界时让相邻检查区域适当交叠。 |
| 对比改动 | 先取基准总览，再以 `compare=true` 编辑并获取总览。上次总览只在同一服务进程的内存中保留一张，同文档、同尺寸才返回对照。换板后重新取基准。 |
| 非视觉操作 | 需要原样执行纯数据脚本时用 `feedback="off"`。不得用它绕开可见改动的回看。 |

Codex 使用 `functions.exec` 时逐个转交响应块，避免只读到 JSON。以下示例在已核实的活动文档上查看整板和一个细节，坐标按实际图面选择。

```js
const result = await tools.mcp__photoshop__photoshop_inspect_canvas({
  document_id: docId, feedback: "both", focus_rect: [240, 360, 1080, 720]
})
for (const block of result.content) {
  if (block.type === "image") image(block)
  if (block.type === "text") text(block.text)
}
```

## 终稿复核

1. 正式展板保留真实分组、独立图层和可编辑文字，按内容命名。图纸与渲染图宜用嵌入式智能对象，按需使用蒙版、调整图层和参考线。禁止拼合、栅格化文字或整张位图装进 PSD，不用空组、隐藏副本或装饰凑数。
2. 每板按任务书、批准版式和最新修改整理独立的应有文字清单，放在工作区。UTF-8，每行一项，多行按实际分行，重复项保留次数。不得从待验 PSD 反推。原 CAD 图内不要求重排的文字另按图纸核对，新增的标注逐项核查。
3. 正式展板从最终路径逐份运行 [psd_audit.py](../scripts/psd_audit.py) 并传入 `--expected-text`，脚本可自动调用 `ac-tools`。中间检查也可直接用 `photoshop_audit_psd` 或 `ac-tools psd-audit`。用独立清单核对文字，清零 FAIL 并核实 WARN。隐藏、空白、零透明度、空边界或完全在画布外的文字不计入覆盖。离线检查不能判断实际遮挡，也不能替代重开。

简洁版式少于 3 个组或 8 个非组图层时，默认提示复核。确认内容独立、分组有意义、文字可改即可，不为数量加层。任务明确采用该数量下限时，CLI 加 `--strict-structure`，MCP 传 `strict_structure: true`。没有实际内容的预留组不计入数量，也不能代替真实分组。结构选项不改变文字清单和文件完整性要求。项目名中的 AI、Firefly 等词只提示核实。未整理的默认图层名（如 Generative Fill 2）需按内容命名，单凭关键词无法判断素材来源。

```sh
ac-tools psd-audit "$psd" --expected-text "$labels" --json
# 正式展板的文字核对
python3 "$skill_dir/scripts/psd_audit.py" "$psd" --expected-text "$labels"
```

4. 用 Photoshop 重开每份终稿，逐板对照清单和画面核实可见、位置、字形和可编辑性。在副本中试改标题、移动一张图、开关分组，验证其他内容独立。按成品尺寸和 100% 局部复查，检查实际导出的 PDF、JPG 或 PNG，定比例图纸实量。
5. 每次局改只同步本轮授权范围内受影响的 PSD、图纸、模型及导出文件。水印版和正式版按本次要求分开。需水印时覆盖主图和关键区域，字样清楚且不妨碍读图。仅按明确要求制作或更新压缩包。按[交付版本记录](delivery-review.md)复核同版，说明仍旧的副本和未验证项。交付目录只放约定成果，使用简短中文名。

零填充且没有可见图层效果的文字不计覆盖。描边、阴影、蒙版和遮挡需结合实际画面复核。离线检查包括合成图数据的基本完整性，不能替代 Photoshop 中重开和试改。

编辑按同一画布队列执行，离线审计可单独进行。批量操作应使用不同的请求编号。取消能阻止仍在排队的操作，已发出的编辑可能已经生效，先查看实际状态再决定下一步。

## 首次配置

推荐使用原生 Rust MCP 代理 `~/.local/bin/photoshop-mcp-rs`（[rust/photoshop-mcp-rs/](../rust/photoshop-mcp-rs/)，stdio 冷启动 **2.25 ms vs 140.2 ms / 62.2x 提速**，零 JS `prototype` monkey-patch，内置严格 PNG/JPEG 解码校验与离线 `photoshop_audit_psd`），懒加载上游锁定的 `@alisaitteke/photoshop-mcp` 1.7.38（仅在调用桌面 Photoshop 工具时拉起 Node）：

```sh
# 1. 安装锁定的上游 @alisaitteke/photoshop-mcp 1.7.38
cd "$skill_dir/mcp/photoshop"
npm ci --omit=dev --omit=optional --ignore-scripts
node --test feedback.test.mjs

# 2. 编译并安装原生 Rust MCP（~/.local/bin/photoshop-mcp-rs）与 ac-tools
bash "$skill_dir/rust/ac-tools/build_and_install.sh"
bash "$skill_dir/rust/photoshop-mcp-rs/build_and_install.sh"
```

注册时将 `photoshop` 的 `command` 指向 `~/.local/bin/photoshop-mcp-rs`，并配置 `PHOTOSHOP_MCP_UPSTREAM="$skill_dir/mcp/photoshop/node_modules/@alisaitteke/photoshop-mcp/dist/index.js"` 与 `AC_TOOLS_BIN="$HOME/.local/bin/ac-tools"`（详见[客户端配置](client-setup.md#mcp-注册)）；同时保留既有 `PHOTOSHOP_PATH`、`ANALYTICS_DISABLED=1`、`PSMCP_FEEDBACK=0`、`PSMCP_UPDATE_CHECK=0` 等环境变量。不要同时启动两个客户端改同一份 PSD。

重新加载 MCP 或新开会话，确认存在 `photoshop_ping`、`photoshop_inspect_canvas` 与 `photoshop_audit_psd`。设 `PSMCP_VISUAL=0` 可进入零改写纯透传模式回退上游原版工具。若出现 `-1743`，在 macOS「隐私与安全性 → 自动化」核对宿主控制 Photoshop 的权限。遇到超时先确认脚本是否仍在执行，勿重放已完成的修改。
