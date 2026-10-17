# Fay 小狗品牌

Fay 的品牌图形是一只黑色垂耳、白色脸部的小狗，配一个暖橙色星芒。应用图标只保留头部，欢迎页使用小狗趴在终端卡片上的插画。

小狗采用收窄的脸颊、较小的鼻口和带白色高光的眼睛，两侧垂耳保留轻微的不对称。脸部与耳朵共用同一份矢量绘制逻辑，侧栏、欢迎页和 macOS 图标保持一致；应用图标四周留出空白，避免脸部挤满图标。

- 墨黑：`#111111`
- 白色：`#FFFFFF`
- 品牌强调色：`#D8835F`，只用于星芒
- 笔刷轮廓使用填充路径，两端收细；不使用 SVG stroke、渐变、模糊或阴影滤镜。

`fay-mark.svg` 是侧栏标志，`fay-app-icon.svg` 是 macOS 图标原稿，`fay-welcome.svg` 是欢迎页静态插画。PNG 和 `packaging/macos/fay.icns` 由这些原稿生成，不在运行时依赖本机文件。

欢迎页的 sprite 图有 21 列、3 行，单格 320px。列表示 0 到 1 的悬停进度，行表示三组笔刷随机种子。原生组件将完整悬停区裁切为 180px，按剩余距离完成约 620ms 的正向或反向动作；线条在悬停时每 140ms 切换，右键菜单可关闭线条动效。系统“减少动态效果”开启时，插画保持静止。

生成资源需要 Node.js、sharp 和 macOS iconutil：

```sh
node scripts/generate-brand.mjs
```

`--skip-icns` 可以只更新矢量、PNG 和预览，保留已有的 ICNS。生成器复用了用户指定的 hand-drawn-illustration 技能中的笔刷算法，相关代码在 `scripts/brand-brush.mjs`。应用中的普通操作图标继续使用 GPUI Kit 的图标。
