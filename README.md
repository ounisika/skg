# 学习图谱 · SKG

> 用图数据库管理考研数学知识点的原生桌面应用。

学习图谱是一个**本地优先**的知识库：把概念、公式、题型、易错点作为节点，把「需要 / 易混 / 推导 / 考查 / 实例」作为边。复习时一边记录，一边看到知识之间的关系，而不是躺在文件夹里的一堆笔记。

数据全部存在本机，仓库不包含任何个人知识库内容。

## 功能

- **关系图谱**：Neo4j 风格力导向布局，拖动平移、滚轮/捏合缩放、缩放按钮、悬停信息
- **图谱过滤**：按知识点类型（概念 / 公式 / 题型 / 易错）和章节筛选，标题实时显示可见数量
- **知识点详情**：Markdown 渲染，`$$...$$` 公式用 [ratex](https://github.com/erweixin/RaTeX) 排版成图片，行内 `$...$` 转成 Unicode 近似
- **语义相似**：调用 DashScope（OpenAI 兼容）embedding，详情页显示余弦最近的前 5 个知识点，可点击跳转
- **编辑**：新增 / 编辑 / 删除知识点，添加 / 删除关系，查看原始 Markdown
- **本地存储**：嵌入式图数据库 [kuzu](https://kuzudb.com/)，每天首次启动自动备份，支持 JSON 导出/导入
- **macOS 原生观感**：`NSVisualEffectView` 磨砂玻璃，全尺寸内容 + 透明标题栏，浅色 / 深色**跟随系统实时切换**

## 技术栈

| 层 | 选型 |
|---|---|
| GUI | Rust + [eframe/egui](https://github.com/emilk/egui)（wgpu 渲染） |
| 图数据库 | [kuzu](https://github.com/kuzudb/kuzu) 0.7（嵌入式，C++ 静态链接） |
| 向量 | DashScope `qwen3.7-text-embedding-flash`（默认，768 维）；无 key 时字符哈希兜底 |
| Markdown | `pulldown-cmark` + 自写 egui 渲染器 |
| 公式 | `ratex-parser/layout/svg` + `resvg`，LaTeX → SVG → 纹理 |
| macOS 玻璃 | `objc2-app-kit` 直接操作 `NSVisualEffectView` |

## 环境要求

- **macOS 11+**（磨砂玻璃和字体加载是 macOS 专用；其他平台可编译，但没有玻璃效果）
- **Rust stable 1.88+**（用到了 `slice::as_chunks`）
- **Xcode Command Line Tools**（C++ 编译器）
- **CMake**（编译 kuzu 的 C++ 部分）

首次构建要编译 kuzu，大约 5–10 分钟；`target/` 会到 5 GB 左右，主要是 kuzu 的 C++ 构建产物。

## 快速开始

```bash
git clone git@github.com:ounisika/skg.git
cd skg
cargo run
```

首次运行会在当前目录创建 `kg_db/`，直接点右上角「＋ 新增」开始录知识点。没有数据库也能启动。

### 配置语义向量（可选）

不配置也能用，但相似检索会退化为字符哈希（只有字面相似，没有语义）。

```bash
export DASHSCOPE_API_KEY="sk-..."
# 可选，默认已指向 DashScope 兼容接口
export KG_EMBED_MODEL="qwen3.7-text-embedding-flash"
# 可选，换成任意 OpenAI 兼容的 embedding 服务
export KG_EMBED_BASE_URL="https://dashscope.aliyuncs.com/compatible-mode/v1"

cargo run
```

换模型后，界面会提示向量模型不一致，首页的「重算全部向量」可以批量重算。也可以先自检：

```bash
cargo run -- --check-embed
```

## 其他命令

```bash
cargo run -- --check-fonts              # 检查中文 TTF 是否能加载
cargo run -- --dump [dir]               # 逐列读取知识库，诊断用
cargo run -- --export [path]            # 导出 JSON（含 768 维向量），默认 exports/kg.json
cargo run -- --import <path>            # 从 JSON 恢复；同名节点覆盖，关系幂等
cargo run -- --migrate <old> <new>      # 迁移旧库（关闭压缩的新库）
```

## 数据与备份

```text
kg_db/                  # kuzu 数据库（已 gitignore）
backups/day-N/          # 每天首次启动自动备份，保留 7 份
exports/                # 手动导出的 JSON
```

这些目录都**不会**提交到仓库。换机器时把 `kg_db/` 或导出的 JSON 带走即可。

## 目录结构

```text
src/
├── main.rs       # 入口与 CLI 子命令
├── db.rs         # kuzu 数据层：schema、节点/关系、向量查询
├── embed.rs      # embedding：DashScope API + 哈希兜底
├── graph.rs      # 力导向布局、图谱绘制、缩放/过滤
├── gui.rs        # 主界面、后台 worker、表单、详情页
├── markdown.rs   # Markdown AST 解析与 egui 渲染
├── math.rs       # LaTeX 公式渲染与缓存
├── theme.rs      # 浅色/深色双主题、调色板
└── export.rs     # JSON 导出/导入
```

## 设计说明

- **UI 线程与数据库线程分离**：`gui.rs` 里的 worker 独占 `Database`/`Connection`，界面通过 `mpsc` 发 `Cmd`、收 `Evt`，数据库操作不会卡 UI。
- **向量维度固定 768**：kuzu 表结构 `FLOAT[768]`；embedding 请求显式带 `dimensions: 768`。
- **kuzu 0.7 的压缩坑**：0.7.1 的 ALP 压缩在读取向量列时会触发 C++ 断言，所以数据库统一 `enable_compression(false)`。升级 kuzu 后可以再评估。
- **相似度**：向量写入前归一化，查询时直接用点积当余弦；界面侧在内存里算前 5 个，不额外查库。
- **图谱布局**：1200×800 虚拟画布上的力导向布局，节点签名不变时跳过重排，避免每次刷新都“跳”。

## 已知限制

- 节点的名字是主键，暂不支持重命名（编辑时名字锁定）
- 行内公式只做 Unicode 近似，复杂式子会退化成 `^(...)` / `_(...)`
- 图谱暂不支持拖动节点、聚焦邻居、按关系类型过滤
- 没有做 `.app` 打包，目前 `cargo run` 启动
- 主要面向 macOS；其他平台可以编译，但磨砂玻璃不可用

## License

[MIT](LICENSE)
