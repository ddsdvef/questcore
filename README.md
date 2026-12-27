# QuestCore — 通用任务核心模组（Starling 0.9.3 / Minecraft 26.3）

纯 `mod_api` 原生模组（`side = "both"`，**无** mixin / internals / bridge / loop / build.rs / 第三方 crate），面向整合包作者的**引擎与内容分离**任务系统。

## 特性

- **纯附件进度持久化 + 客户端同步**：`questcore:progress` 注册在玩家附件上（`serialize` 落盘、`sync` 同步客户端副本、`copy_on_death` 死亡保留）。持久化 `AttachmentCodec` 与同步 `AttachmentSyncCodec` **完全共用同一个 v2 NBT 编解码**（`persist::to_compound` / `persist::from_compound`），显式包含 `completed`、`unlocked`、`tracked_id`、`current`、`target` 和每项明细 `cur[{id,current,target}]`，解码按规范化 `id` 还原而不依赖数组下标，并自动迁移 Phase 1 的 v1 字节格式老存档。
- **统一 id 规范化**：`quest::canon_id`（trim、小写、无命名空间补 `questcore:`）是唯一 id 比较入口；前置 `requires`、`completed`、`tracked_id` 写带不带命名空间都能匹配。
- **右上角任务 HUD（支持折叠）**（`render_gui_post` 画在 `event.draw`）：
  - 展开态：当前追踪任务标题、各目标 `x/y` 与进度条、描述；左上角有 `[–]` 折叠按钮。
  - 折叠态：单行紧凑胶囊 `✦ 标题 x/y [+]`，只占约 20px 逻辑高度。
  - 与任务书**共用同一份状态快照和追踪解析函数** `ui_state_snapshot()` / `engine::tracked_quest_index()`：只从「已解锁且未完成」中自动追踪，全无则 HUD 不画；打开任务屏绝不清空客户端缓存。
  - 新增设置项：`hud_collapsed`（默认折叠任务 HUD，切换后由 `host.set_setting` 持久化，重启游戏保持）、`hud_y_offset`（默认 52，避开右上角 K 触控按钮）。
- **任务分类与优先级**：
  - `category`（默认 `"default"`）与 `priority`（默认 `0`），常见分类自动显示中文（生存/战斗/探索/技术/默认）。
  - 任务书顶栏下方为**分类页签**（按钮高 28px，显示 `名称 已完成/总数`），横向可拖拽滚动，溢出时右侧显示 `◀` `▶` 翻页按钮；「全部」页签显示总完成度。
  - 列表排序：已解锁/进行中（含已完成）优先于未解锁 → `priority` 降序 → `order` 升序 → 定义顺序；锁定任务灰显沉底并列出缺失前置。
- **节点树视图**：
  - 任务书顶栏「列表 / 节点树」随时切换。
  - 节点卡片：图标、标题、状态色边框与徽章、主目标进度、`★priority` 星标、进度条、分类/跨分类前置提示。
  - 前置连线：前置已完成用**绿色高亮实线**，未满足用**灰色虚线**（折线弯头连接）。
  - 布局：有 `position` 使用显式坐标，否则按前置深度自动分列、按优先级排行并自动避让重叠；节点过滤到某分类时只画该分类节点，跨分类前置在卡片/详情面板标注并支持一键跳转。
  - 交互：按住画布**拖拽平移**、`−` / 百分比 / `+` 按钮缩放（滚轮也可缩放，范围 0.45–1.8），「居中追踪/选中」（优先居中选中节点，其次当前追踪任务）与「重置视图」按钮；只绘制视口内可见节点与包围盒相交连线，并用 `with_scissor` 裁剪。
  - 点击节点：右侧弹出**详情面板**（描述、目标进度、可点击前置列表、奖励、追踪按钮、关闭按钮）。已解锁任务可一键追踪；锁定任务点按会高亮缺失前置节点（若在其它分类会自动切换分类并居中）并提示缺少哪个前置。
- **服务端权威推进与奖励**：支持 `collect`（拾取）、`break`（破坏方块）、`kill`（击杀实体）、`craft`（合成）四类目标，支持精确 id 与 `#tag`；前置全部完成才解锁；完成立即发一次物品/经验奖励并自动切追踪到下一个已解锁高优先级任务。

## 操作方式速查

| 操作 | 方式 |
| --- | --- |
| 打开/关闭任务书 | 按 `K` 键（可给触屏自定义按钮绑 `key.keyboard.k`）、或输入 `/g` `/qc` `/questcore`（客户端本地开屏）；任务屏内按 `K`/`Esc` 或点右上角「关闭」 |
| 折叠/展开 HUD | 主推：按 `H` 键（推荐在触控布局加一个自定义按钮绑 `key.keyboard.h`），或聊天输入 `/qc hud`（切换）/ `/qc hud collapse`（折叠）/ `/qc hud expand`（展开）；鼠标/虚拟鼠标也可点 HUD 上的 `[–]` / `[+]`（折叠态点整条胶囊） |
| 切换视图 | 任务书顶栏「列表」/「节点树」 |
| 切换分类 | 任务书分类页签「全部 / 生存 / 探索 / 战斗…」，页签多时横向拖动或点右侧 `◀` `▶` |
| 列表视图交互 | 点已解锁/进行中行切换追踪；点锁定行提示缺失前置 |
| 节点树交互 | 拖动空白画布平移；`−`/`+` 缩放；点百分比重置缩放并居中；「居中追踪/选中」「重置视图」；点卡片打开详情，点详情中前置项跳转高亮 |

## 命令与快捷键

- 客户端本地命令（`executes_client`，不经过服务端）：
  - `/g`、`/qc`、`/questcore`：打开/关闭任务书
  - `/qc hud`、`/qc hud toggle`、`/qc hud collapse`、`/qc hud expand`（`/g hud`、`/questcore hud` 同样支持）：切换 HUD 折叠状态并持久化
- 服务端命令（权威修改进度/追踪，参数支持省略 `questcore:` 前缀）：
  - `/questcore track <id>`：追踪指定任务（如 `/questcore track mine_stone` 或 `/questcore track questcore:mine_stone`；未解锁任务会被拒绝并提示前置）
  - `/questcore untrack`：取消显式追踪（回到自动追踪模式）
  - `/questcore progress`：聊天栏打印总完成度与当前追踪目标进度
  - `/questcore list`：聊天栏列出所有任务及状态与分类
- 键位映射（Options → Controls 可改键，也可绑到手机触屏自定义按钮）：
  - `open_book`：默认 `K`，冲突上下文 `Universal`（同时保留 `input_key` 处理以便任务屏内 K 可关屏）
  - `toggle_hud`：默认 `H`，冲突上下文 `InGame`

## 任务内容与引擎分离

引擎（`src/engine.rs` / `src/state.rs` / `src/persist.rs` / `src/tree.rs`）不含具体任务文案；任务内容放在 `data/questcore/quests/*.json`。

示例（`data/questcore/quests/01_collect_logs.json`）：

```json
{
  "id": "questcore:collect_logs",
  "order": 10,
  "category": "survival",
  "priority": 100,
  "position": { "x": 40, "y": 140 },
  "title": "第一步：采集原木",
  "desc": "砍树并拾取 10 个原木（支持各类原木）",
  "icon": "minecraft:oak_log",
  "requires": [],
  "objectives": [
    { "type": "collect", "match": ["#minecraft:logs"], "count": 10, "label": "原木" }
  ],
  "rewards": [
    { "type": "item", "id": "minecraft:bread", "count": 4 },
    { "type": "xp", "points": 20 }
  ]
}
```

字段说明：
- `id`：`namespace:path`，命令与 `requires` 里可省略默认前缀 `questcore:`。
- `order`：次级排序键（数字越小越靠前，也用于自动追踪平局决胜）。
- `category`（可选，默认 `"default"`）：分类页签与节点过滤依据；常用值 `survival`（生存）、`explore`（探索）、`combat`（战斗）、`tech`（技术）、`default`（默认），也可自定义小写字母数字 `-` `_`（1–32 字符）。
- `priority`（可选，默认 `0`）：整数，越大越靠前。列表中在「已解锁/锁定」分组内按 `priority` 降序排；自动追踪在「已解锁未完成」集合中按 `(-priority, order)` 选择。卡片与列表用 `★N` 显示非 0 优先级。
- `position`（可选）：`{"x": int, "y": int}`（或 `{"col": int, "row": int}`），节点树世界坐标；不填则按前置深度自动分列布局。
- `requires`：前置任务 id 数组，全部完成后才解锁。
- `objectives[].type`：`collect` / `break` / `kill` / `craft`。
- `objectives[].match`：资源 id 或 `#命名空间:标签`（如 `#minecraft:logs`）。
- `rewards`：`{"type":"item","id":"...","count":N}` 或 `{"type":"xp","points":N}`。

### 内置示例任务（3 个，分属不同分类与优先级）

| 文件 | id | category | priority | position | 目标 |
| --- | --- | --- | --- | --- | --- |
| `01_collect_logs.json` | `questcore:collect_logs` | `survival`（生存） | `100` | `(40, 140)` | 采集 10 原木（`#minecraft:logs`） |
| `02_mine_stone.json` | `questcore:mine_stone` | `explore`（探索） | `80` | `(300, 40)` | 前置 `collect_logs`，破坏 16 石头 |
| `03_kill_zombies.json` | `questcore:kill_zombies` | `combat`（战斗） | `60` | `(300, 250)` | 前置 `collect_logs`，击杀 5 僵尸 |

**修改任务后**：运行 `python3 tools/gen_quests_rs.py` 重新生成静态表 `src/quests_gen.rs`（遵守官方预编译禁用 `include!` 的规则），然后 `cargo check --offline` / `cargo test --lib --offline` / 推 GitHub CI 构建。

## 构建、测试与预编译安装

- 本地自测：`cargo check --offline` 与 `cargo test --lib --offline`（10 个单元测试覆盖状态一致性回归、前置解锁、id 规范化、真实 `AttachmentCodec`/`AttachmentSyncCodec` NBT 往返、自动追踪边界、v1→v2 迁移、分类排序与节点树布局裁剪）。
- CI：`.github/workflows/ci.yml`（`gen_quests_rs.py --check` + lang JSON + `lint_rs.py` → `cargo sunrise-mod check` / `cargo test --lib` / `cargo sunrise-mod build` 上传 `questcore-build` artifact）。
- 预编译：`.github/workflows/precompile.yml`（GitHub Actions runner 调用官方编译服务 `/v2/mod`，轮询 release 直到 `state == "done"`；不要在本机直连 `*.workers.dev`）。
- 安装：把与预编译 `source` 的 sha256 逐字节一致的 `questcore.smod` 放到 `/sdcard/Starling/sunrise-native-mods/questcore.smod`，确保 `/sdcard/Starling/sunrise-mods.txt` 含 `mod.questcore:true`，然后在游戏内 **选项 → 模组… → 确认 QuestCore 开启 → 点 Compile → 重启游戏**。
