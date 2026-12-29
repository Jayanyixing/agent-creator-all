# PDF 叠图与重打比对

用内置的 `ac-tools pdf-overlay` 比对两张 PDF 页面的矢量轮廓和描边线宽。工具在本机运行，不调用制图软件。使用已编译的 `ac-tools` 即可。首次编译和技能目录位置见[客户端配置](client-setup.md)。

## 设置控制点

在 `controls.json` 内依次填写改前和改后页面上的对应点。原点为旋转后可见裁切框的左下角，向右为 X 正向，向上为 Y 正向。单位为 PDF 点，72 pt 等于 1 英寸。至少选三对不共线的固定点，优先用分布在图面不同位置且未改动的轴网交点。提供四对以上可用残差检查配准质量。

```json
{
  "reference": [[72,72],[360,72],[72,288],[360,288]],
  "generated": [[74,72],[362,72],[74,288],[362,288]],
  "tolerance_pt": 0.5,
  "width_tolerance_pt": 0.1
}
```

`tolerance_pt` 为端点距离和控制点最大残差的容差，必须为正数。`width_tolerance_pt` 为线宽绝对差容差，可取零。省略时沿用端点容差。示例数值须按图纸和任务要求调整。

## 比对一页

```sh
"$HOME/.local/bin/ac-tools" pdf-overlay "改前.pdf" "改后.pdf" controls.json "叠图复核" \
  --reference-page 2 --generated-page 2
```

两份文件的页码分别指定，从 1 开始，默认都取第一页。需要局部图时追加 `--crop LEFT BOTTOM RIGHT TOP`，以改前页面的可见范围为界。这只改变 PNG 取景，报告仍核对整页。页码、控制点、两份输入和取景范围均通过校验后才准备输出目录。建议使用新输出目录。默认保护已有结果，明确传入 `--overwrite` 才允许替换同名普通文件。输入原件、指向原件的别名、符号链接、硬链接和非普通输出文件受保护。

文件名以 `-` 开头时，把全部选项放在 `--` 前，四个路径按原顺序放在后面。例如 `ac-tools pdf-overlay --reference-page 2 --generated-page 2 -- -改前.pdf -改后.pdf controls.json 叠图复核`。

也可运行 `python3 "$skill_dir/scripts/pdf_overlay.py" 改前.pdf 改后.pdf controls.json 叠图复核` 并传入相同选项。这个入口只用 Python 标准库。显式设置 `AC_TOOLS_BIN` 时只使用指定程序。未设置时先找用户共享安装，再找技能内的 `rust/ac-tools/dist/ac-tools`。找不到程序或启动失败时，退出码为 2，标准输出包含 `ok=false` 和 `error` 的 JSON。

## 查看结果

- **overlay.png** 中灰线表示匹配，红线表示只在改前有，蓝线表示只在改后有。线宽超限处画蓝线并加红色外缘。定位用的颜色与线粗经过增强，实际数值见报告。
- **differences.json** 的 `inputs` 记录输入文件的 SHA-256、页码、可见尺寸、旋转和路径数量。`registration` 记录用全部控制点最小二乘拟合的仿射变换、两个方向的缩放、各点残差、均方根和最大残差。工具将改后图形配准到改前坐标系，并按线段法向换算线宽。
- `geometry.missing` 和 `geometry.extra` 分别列出缺失和新增的边。描边、普通填充和奇偶填充的边界分别按两端位置一一匹配。反向绘制可匹配，重复绘制会保留次数。`width.compared`、`width.exceeded` 和 `width.differences` 列出可比描边总数、超限数和逐条差值。只改线宽时不会把同一条线同时计作增删。
- **退出码 0** 表示本次指定页面的可比边界和线宽在容差内，报告中 `drawing_accepted` 为真。**退出码 2** 时先查看标准输出里的 `ok`。为真表示报告已生成但有差异或未核实内容，`review_required` 为真。为假表示命令失败，本次没有发布新报告，勿沿用旧结果。

支持多内容流、Flate 压缩、嵌套 Form、直线、矩形、折线、三次贝塞尔曲线和填充边界。曲线按容差细分，不同的分段方式可能产生额外差异。颜色、字体、线帽、填充内部和打印比例须另核。扫描页、无可比线条、未展开的文字或图像、复杂裁剪和部分图形状态会提示复核。若配准出现镜像或控制点残差超限，请复查对应关系。配准允许缩放，定比例图仍须在原 PDF 上实测已知尺寸。

每份 PDF 的对象流、交叉引用流、所选页面及其 Form 和内联压缩图像共用 64 MiB 解码额度。结构流可直接读取或采用 Flate 压缩，支持常见的 PNG 行预测器。超限或结构流无法安全解码时返回错误，保留已有报告。

含内联图像的页面会跳过图像像素，继续核对图像前后的矢量路径，报告中 `review_required=true`。图像边界不明确、数据截断或超出解压预算时停止比对，返回 `ok=false`。页面和 Form 内容流支持 ASCII85、Flate 及其顺序组合，每层都计入解码额度。内容流支持 PDF 空白和注释，字符串内的百分号仍作为文字处理。

## 复核同版重打的外观

相同布局、纸幅及比例的两次打印预期外观一致时，可选用 Poppler 在相同分辨率把每页渲染为 PPM，再比较整组文件。发现像素变化后在原 PDF 放大核对线型、字体和版面。细节小于当前分辨率时提高 DPI 重测。

```sh
print_check=$(mktemp -d) &&
  mkdir "$print_check/first" "$print_check/second" &&
  pdftoppm -r 150 -cropbox "第一次打印.pdf" "$print_check/first/page" &&
  pdftoppm -r 150 -cropbox "第二次打印.pdf" "$print_check/second/page" &&
  diff -qr "$print_check/first" "$print_check/second"
```

`diff` 返回 0 表示同分辨率下各页渲染相同，1 表示存在差异。按[交付版本校验](delivery-review.md)记录实际查看的文件和页码。
