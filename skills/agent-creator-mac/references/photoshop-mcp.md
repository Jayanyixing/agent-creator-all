# Photoshop 展板制作与逐步看图

用当前项目的任务书、客户反馈、定稿图模和参考图确定这一版要讲清什么。**每做完一个区域，先看实际画面，发现问题就改，再看同一位置。** 只复核时跳过所有写入步骤。

## 开工前

- 核对幅面、方向、张数、分辨率、色彩、出图比例、指定图种与原文件格式。确认哪些位置要留给手绘、照片或署名，区分盲审留空与可见填写栏。先用已知尺寸判断能否放下，图纸缩放后按实测标比例。
- 列出每板主题、主图、必备图纸、分析图和应有的文字。对照任务书查遗漏，检查同一张图是否跨板重复。各板共享字体层级、主题色和线型，构图随内容改变。
- 将参考图和本案素材并排看。找出第一眼看到的内容、主图占比、视角、疏密、字图关系、裁切与融边方法。参考图只提供排版依据。若视角看不出改造节点，先换机位或重出图。
- 明确最新图纸、模型和客户批准版本分别控制哪些内容。检查门窗、柱、楼梯、屋顶、道路、停车数量、指北方向和指标。技术图按约定取自同版 CAD 或模型，指定 AutoCAD 时用原生出图。依照[图模交接](pipeline-handoff.md)核比例，渲染不擅改几何。

## 边做边看边改

1. 调用 `photoshop_ping`，用 `photoshop_get_state` 核对当前文档、尺寸和图层。有多个标签时用 `photoshop_list_documents` 确认目标，必要时用 `photoshop_set_active_document` 切到目标。每次传入对应的 `document_id`。已有作品先看原版，记清允许修改的区域。
2. 确认有 `photoshop_inspect_canvas`。新板先排主图、标题和主要图纸的实际占位，检查构图再细排。优先用原生图层工具。复杂排版需要 JSX 时，每次只完成一个可判断的区域，保留目标文档打开且活动。脚本返回后才能看到画面，禁止一次做完整套再统一回看。
3. 查看返回的每一张图片。先判断当前最显眼的内容，再对照参考和任务目标。发现偏差时只改相关图层，复看同一区域和相邻边界。无须每步都请用户确认。需要多次调整时在工作区简记原因、已认可的版式与下一步，不把过程文字放上展板。
4. 查看局部时包含邻近的图名、边线或图例。自动取景跟随当前活动图层，长图和跨区改动要指定范围逐块看。局改前后比较整板，核实未授权部分、其他板和已通过区域没有发生意外变化。
5. 若客户端没有自动回图，改完每个区域主动调用 `photoshop_get_preview` 并查看图片，局部用临时副本原尺寸裁图。图像缺失、文档切换或回图失败时，先查状态、再单独取图，不重复执行已完成的编辑。未看到实际画面时，不将脚本成功当作验收通过。

### 分阶段看什么

| 阶段 | 看图后的判断和修改 |
| --- | --- |
| 主图与构图 | 缩小整板，第一眼能找到设计主体和改造位置吗？主次不清先改图幅、镜头和层级。参考需要错落拼贴时，避免等宽卡片、机械横带和生硬贴图，保持关键边线对齐。 |
| 内容与分析 | 每张图回答一个具体问题。缺内容就补有依据的节点、剖面、场地或使用分析。撤掉重复裁图、近似鸟瞰和换标题的同类分析。按[分析图规范](../SKILL.md#建筑分析图制作规范)把现状问题、设计策略和节点落回总平，沿实际出入口走查流线。 |
| 技术图与文字 | 按成品尺度看主次，再看 100% 局部。检查轴号、尺寸、标高、线宽、遮挡、图例、比例尺、引线和图名归属。查清楼层关系、色块越界、蒙版硬边、字体替换、断字和乱码。 |
| 全套并排 | 按相同缩放比例并排看。对照主题、字重、留白和色彩，逐张说清新增信息。局部过挤先去重复，再调整图幅。资料不足时保留合理留白。 |

默认只保留必要图名、空间名称、轴号、尺寸、标高、比例及图例。明确要求的设计说明或署名安排正式可读的位置。去掉装饰编号、无关英文副题、来源提示、页脚规格、内部注释和重复图注，同时检查置入素材自带文字。保留必要的合规署名和按要求制作的审阅水印。

### 取图参数

| 需求 | 使用方法 |
| --- | --- |
| 编辑后自动回看 | 支持的编辑工具默认 `feedback="auto"`。整图为长边最多 1536 px 的 JPEG。大画布上的小图层还会返回原尺寸 PNG。查询、保存和关闭通常不回图。 |
| 单独看画面 | `photoshop_inspect_canvas` 需要当前活动文档正整数 ID。`feedback` 可选 `overview`、`detail`、`both`。只读脚本没有历史变化时，单独调用取图。 |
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

1. 交付真实分组、独立图层和可编辑文字的 PSD。按主图、分析图、技术图、图名及标注分组，按内容命名。图纸、渲染图用嵌入式智能对象，配合蒙版、调整图层和参考线。禁止拼合、栅格化文字或整图装进 PSD。审计下限为 3 个组、8 个非组图层，不用空组、隐藏复制或装饰凑数。
2. 每板按任务书、批准版式和最新修改整理独立的应有文字清单，放在工作区。UTF-8，每行一项，多行按实际分行，重复项保留次数。不得从待验 PSD 反推。原 CAD 图内不要求重排的文字另按图纸核对，新增的标注逐项核查。
3. 逐板在最终路径执行下列命令。没有清单时只能报告结构检查。清零 `FAIL`，逐条核实 `WARN`。脚本会排除隐藏、空白和零透明度文字，无法判断遮挡和烘焙在底图里的重字。

```sh
uv run --with psd-tools python "$skill_dir/scripts/psd_audit.py" "$psd" --expected-text "$labels"
```

4. 用 Photoshop 重开每份终稿，逐板对照清单和画面核实可见、位置、字形和可编辑性。在副本中试改标题、移动一张图、开关分组，验证其他内容独立。按成品尺寸和 100% 局部复查，检查实际导出的 PDF、JPG 或 PNG，定比例图纸实量。
5. 每次局改只同步本轮授权范围内受影响的 PSD、图纸、模型及导出文件。水印版和正式版按本次要求分开。需水印时覆盖主图和关键区域，字样清楚且不妨碍读图。仅按明确要求制作或更新压缩包。按[交付版本记录](delivery-review.md)复核同版，说明仍旧的副本和未验证项。交付目录只放约定成果，使用简短中文名。

## 首次配置

内置入口 `mcp/photoshop/visual.mjs` 相对自身加载锁定的 `@alisaitteke/photoshop-mcp` 1.7.38。使用本机 Photoshop 和 Node.js。已有相同版本依赖时直接复用，首次安装在技能目录执行以下命令。若 `node_modules` 是共享链接，先检查依赖版本，避免在共享位置重装。

```sh
cd "$skill_dir/mcp/photoshop"
npm ci --omit=dev --omit=optional --ignore-scripts
node --test feedback.test.mjs
photoshop_node="$(command -v node)"
photoshop_entry="$PWD/visual.mjs"
```

已有 `photoshop` 服务时，只把原启动脚本参数改为已安装技能的 `mcp/photoshop/visual.mjs` 绝对路径，保留命令、环境、开关和其他 MCP 配置。只需一个同名服务。不要同时启动两个客户端改同一份 PSD。运行时不依赖独立的画布反馈目录。

新注册时选用对应客户端的一条命令。

```sh
# Codex
codex mcp add photoshop --env ANALYTICS_DISABLED=1 --env PSMCP_FEEDBACK=0 \
  --env PSMCP_UPDATE_CHECK=0 -- "$photoshop_node" "$photoshop_entry"

# Claude Code
claude mcp add --scope user --transport stdio photoshop --env ANALYTICS_DISABLED=1 \
  --env PSMCP_FEEDBACK=0 --env PSMCP_UPDATE_CHECK=0 -- "$photoshop_node" "$photoshop_entry"

# Hermes
hermes mcp add photoshop --command "$photoshop_node" --env ANALYTICS_DISABLED=1 \
  --env PSMCP_FEEDBACK=0 --env PSMCP_UPDATE_CHECK=0 --args "$photoshop_entry"
```

Gemini CLI 或 Antigravity 把以下条目合入现有 `mcpServers`，路径换成实际绝对路径。

```json
"photoshop": {
  "command": "/absolute/path/to/node",
  "args": ["/absolute/path/to/agent-creator-mac/mcp/photoshop/visual.mjs"],
  "env": {"ANALYTICS_DISABLED": "1", "PSMCP_FEEDBACK": "0", "PSMCP_UPDATE_CHECK": "0"}
}
```

重新加载 MCP 或新开会话。若只有 `photoshop_ping` 而无 `photoshop_inspect_canvas`，检查启动路径和 `PSMCP_VISUAL`，再在临时文档测试一次回图。`PSMCP_VISUAL=0` 可回到上游原版工具。若出现 `-1743`，在 macOS「隐私与安全性 → 自动化」核对宿主控制 Photoshop 的权限。遇到超时先确认脚本是否仍在执行，勿重放已完成的修改。
