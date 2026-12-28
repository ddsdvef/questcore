# QuestCore — 通用任务核心模组（Starling 0.9.3 / Minecraft 26.3）

纯 `mod_api` 原生模组（`side = "both"`，**无** mixin / internals / bridge / loop / build.rs / 第三方 crate），面向整合包作者的**引擎与内容分离**任务系统。

## 特性

- **纯附件进度持久化 + 客户端同步**：`questcore:progress` 注册在玩家附件上（`serialize` 落盘、`sync` 同步客户端副本、`copy_on_death` 死亡保留）。持久化 `AttachmentCodec` 与同步 `AttachmentSyncCodec` **完全共用同一个 v2 NBT 编解码**（`persist::to_compound` / `persist::from_compound`），显式包含 `completed`、`unlocked`、`tracked_id`、`current`、`target` 和每项明细 `cur[{id,current,target}]`，解码按规范化 `id` 还原而不依赖数组下标，并自动迁移 Phase 1 的 v1 字节格式老存档。
- **统一 id 规范化**：`quest::canon_id`（trim、小写、无命名空间补 `questcore:`）是唯一 id 比较入口；前置 `requires`、`completed`、`tracked_id` 写带不带命名空间都能匹配。
- **右上角任务 HUD（支持折叠，默认贴右上角）**（`render_gui_post` 画在 `event.draw`）：
  - 展开态：当前追踪任务标题、各目标 `x/y` 与进度条、描述；左上角有 `[–]` 折叠按钮。
  - 折叠态：单行紧凑胶囊 `✦ 标题 x/y [+]`，只占约 18px 逻辑高度。
  - **坐标全部为逻辑 GUI 像素**（`DrawContext::size()` / `DrawContext` 绘制坐标 / `host.cursor()` / `screen.mouse` 同一坐标系，如手机 `555×256`）。绘制矩形与 `HUD_TOGGLE_RECTS` 命中热区共用同一套 GUI 像素坐标，不再乘第二次缩放系数（v3 修复了 v2 把 GUI 尺寸当物理像素导致的错位）。
  - 与任务书**共用同一份状态快照和追踪解析函数** `ui_state_snapshot()` / `engine::tracked_quest_index()`：只从「已解锁且未完成」中自动追踪，全无则 HUD 不画；打开任务屏绝不清空客户端缓存。
  - 设置项：`hud_collapsed`（默认折叠任务 HUD，切换后由 `host.set_setting` 持久化，重启游戏保持）、`hud_y_offset`（**默认 0 = 贴右上角**，如与右上角触控按钮（K 浮层）重叠可在设置里往下微调 0–160）。
  - **HUD 点击的真实情况（v3 查实的引擎层限制）**：手机开启触控控件时，`WindowEvent::Touch` 在 `mobile_touch` 就被吞掉（只有在虚拟鼠标模式下手指才会移动 `cursor` 并合成鼠标点击），所以手指直接点 HUD 到不了 `mouse_button_pre`；HUD 上的 `[–]` / `[+]` 对鼠标/虚拟鼠标有效（坐标已修复）。**手机主推**：H 键（在触控布局加自定义按钮绑 `key.keyboard.h`，经 `key_input` → 模组键位映射/`input_key` 到达）、或输入 `/qc hud`（本地命令）——两者都能折叠/展开并持久化。
- **任务分类与优先级**：
  - `category`（默认 `"default"`）与 `priority`（默认 `0`），常见分类自动显示中文（生存/战斗/探索/技术/默认）。
  - 任务书顶栏下方为**分类页签**（按钮高 28px，显示 `名称 已完成/总数`），横向可拖拽滚动，溢出时右侧显示 `◀` `▶` 翻页按钮；「全部」页签显示总完成度。
  - 列表排序：已解锁/进行中（含已完成）优先于未解锁 → `priority` 降序 → `order` 升序 → 定义顺序；锁定任务灰显沉底并列出缺失前置。
- **任务书整体布局（FTB Quests 风格：可折叠侧边栏 + 大主视图）**：
  - **左上角顶部极简栏（高 24）**：左侧 `✦ 任务核心 · 当前分类名 完成/总数`；右侧 `[列表] [节点树] [关闭]`。“当前追踪”不再占整行横幅，移到底部状态条。
  - **左侧可折叠垂直侧边栏**（展开宽 96，折叠宽 30）：每个分类一项，含首字图标方块、名称、`完成/总数` 与完成度微条；选中项金色边框+左侧色条高亮；点左上角 `[◀]`/`[▶]` 折叠成 30px 窄条（仅显示首字与展开箭头），点窄条任意处可展开。
  - **主内容区占面板 ≥ 82% 宽、高度 ≥ 80% 面板高**（`ui_logic::screen_metrics` 纯函数可测）。
  - **底部上下文状态/工具条（高 20）**：列表视图显示当前分类任务数/提示/回执；节点树显示 `−`、`缩放百分比（点击重置）`、`+`、`居中`、`重置视图` 与 `当前分类 N 个节点`。
  - **右侧详情抽屉**（仅点击节点/行才出现，宽约 150–200 且 ≤ 画布 34%，不点时完全隐藏不占画布）：图标、标题、状态徽章、分类、描述、目标进度、可点击前置列表（跨分类标注并点击自动切分类+居中高亮）、奖励、追踪按钮、关闭。
- **列表视图**：宽行卡片占满主区宽度，含图标、标题、状态徽章、`★priority`、目标/前置提示、进度条、分类·奖励；点已解锁/进行中行切换追踪并弹出详情抽屉；点锁定行提示缺前置（树视图下自动切分类并居中高亮前置）。
- **节点树视图**：
  - 主区域全画布（不再被工具栏占一条）；当前分类过滤只显示该分类节点，底栏统计为 `当前分类 N 个节点`（不是固定 3）。
  - 前置连线：已完成用**绿色高亮实线**，未满足用**灰色虚线**（折线弯头连接）；跨分类前置在卡片与详情里标注。
  - 布局：有 `position` 用显式坐标，否则按前置深度自动分列、按优先级排行并自动避让重叠；只绘制视口内可见节点与包围盒相交连线，并用 `with_scissor` 裁剪。
  - **拖动与缩放严格分离（v3 修复）**：单指拖动只调用 `TreeView::pan_by`（永不改 zoom，阈值 >7px 才开始平移）；缩放只由底栏 `+/-` / 百分比按钮 / 「重置视图」触发；滚轮在树视图**只平移绝不缩放**，且拖拽中一律忽略滚轮事件（触屏部分路径会把滑动手势合成为 `MouseWheel`，这就是 v2「拖动误缩放」的根因）。
  - 点节点才在右侧弹出详情抽屉；点画布空白处关闭详情。
- **服务端权威推进与奖励**：支持 `collect`（拾取）、`break`（破坏方块）、`kill`（击杀实体）、`craft`（合成）四类目标，支持精确 id 与 `#tag`；前置全部完成才解锁；完成立即发一次物品/经验奖励并自动切追踪到下一个已解锁高优先级任务。

## 操作方式速查

| 操作 | 方式 |
| --- | --- |
| 打开/关闭任务书 | 按 `K` 键（可给触屏自定义按钮绑 `key.keyboard.k`）、或输入 `/g` `/qc` `/questcore`（客户端本地开屏）；任务屏内按 `K`/`Esc` 或点顶栏右侧「关闭」 |
| 折叠/展开 HUD | **手机主推**：按 `H` 键（在触控布局加一个自定义按钮绑 `key.keyboard.h`）或输入 `/qc hud`（切换）/ `/qc hud collapse`（折叠）/ `/qc hud expand`（展开）；鼠标/虚拟鼠标可点 HUD 上的 `[–]` / `[+]`（折叠态点整条胶囊）。手指直接点 HUD 在触屏控件模式下引擎不会发鼠标事件（见上） |
| 侧边栏折叠/展开 | 点侧栏左上角 `◀`（折叠成 30px 窄条）；折叠后点窄条任意处展开 |
| 切换分类 | 点左侧边栏「全部 / 生存 / 探索 / 战斗…」，显示改名与 `完成/总数` |
| 切换视图 | 顶栏右侧「列表」/「节点树」 |
| 列表视图交互 | 点已解锁/进行中行切换追踪并右侧弹详情；点锁定行提示缺失前置（树视图自动切分类居中高亮前置） |
| 节点树交互 | 单指拖动平移（绝不改缩放）；底栏 `−` / 百分比（点击重置缩放）/ `+` / 居中 / 重置视图；点节点右侧弹详情，点空白关详情；详情中点前置项跳转居中高亮 |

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
- `position`（可选）：`{"x": int, "y": int}`（或 `{"col": int, "row": int}`），节点树世界坐标；不填则按「分支泳道 + 前置深度」自动布局（v4 起）。旧 JSON 不写 `branch`/`optional` 完全兼容。
- `branch`（可选，v4 新增）：FTB 式任务分支标识（1–32 小写字母数字 `-` `_`），示例值 `main`（主线）/ `combat`（战斗支线）/ `explore`（探索支线）/ `merge`（汇合）；缺省 `""` 时泳道退回分类名。
- `optional`（可选，v4 新增，默认 `false`）：`true` 表示可选支线，节点树用淡色/虚线连边 + 卡片左下「可选」标签，详情显示「可选支线」。
- `requires`：前置任务 id 数组，全部完成后才解锁。
- `objectives[].type`：`collect` / `break` / `kill` / `craft`。
- `objectives[].match`：资源 id 或 `#命名空间:标签`（如 `#minecraft:logs`）。
- `rewards`：`{"type":"item","id":"...","count":N}` 或 `{"type":"xp","points":N}`。

### 内置示例任务（7 个：主线 + 战斗支线 + 可选探索支线 + 可选汇合）

| 文件 | id | category | branch | optional | priority | 前置 | 目标 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `01_collect_logs.json` | `questcore:collect_logs` | `survival` | `main` | 否 | `100` | — | 采集 10 原木（`#minecraft:logs`） |
| `02_mine_stone.json` | `questcore:mine_stone` | `explore` | `main` | 否 | `80` | `collect_logs` | 破坏 16 石头 |
| `03_kill_zombies.json` | `questcore:kill_zombies` | `combat` | `combat` | 否 | `60` | `collect_logs` | 击杀 5 僵尸 |
| `04_craft_torches.json` | `questcore:craft_torches` | `survival` | `main` | 否 | `55` | `mine_stone` | 合成 8 火把 |
| `05_explore_cave.json` | `questcore:explore_cave` | `explore` | `explore` | 是 | `40` | `collect_logs` | 破坏 8 煤矿石 |
| `06_kill_skeletons.json` | `questcore:kill_skeletons` | `combat` | `combat` | 否 | `30` | `kill_zombies` | 击杀 5 骷髅 |
| `07_make_pickaxe.json` | `questcore:make_pickaxe` | `survival` | `merge` | 是 | `20` | `mine_stone` + `kill_zombies` | 合成 1 石镐 |

所有示例任务不再写 `position`（改由分支泳道自动布局）；旧 JSON 若保留 `position` 仍优先生效。

**修改任务后**：运行 `python3 tools/gen_quests_rs.py` 重新生成静态表 `src/quests_gen.rs`（遵守官方预编译禁用 `include!` 的规则），然后 `cargo check --offline` / `cargo test --lib --offline` / 推 GitHub CI 构建。

## 构建、测试与预编译安装

- 本地自测：`RUSTFLAGS="-D warnings" cargo check --offline` 与 `cargo test --lib --offline`（29 个单元测试覆盖状态一致性回归、前置解锁、id 规范化、真实 `AttachmentCodec`/`AttachmentSyncCodec` NBT 往返、自动追踪边界、v1→v2 迁移、分类排序与节点树布局裁剪；v3 新增 HUD 折叠动作/持久化语义、HUD 绘制与命中矩形（GUI 像素）一致性、节点树拖拽只改 pan 不改 zoom、缩放按钮改 zoom、滚轮不缩放且拖拽中忽略、侧边栏折叠与布局占比、分类过滤计数一致、点节点开详情/点空白关详情；v4 新增横/纵/斜向 pan 与内容边界 clamp、详情 `detail_layout` 顺序堆叠不重叠且 7 个示例在手机/大字模式都能显示奖励行、奖励中文名映射、分支泳道布局不重叠与 optional/cross_branch 边标记、旧 JSON 无 branch 兼容、顶栏避开触控 Back 内缩 56px、选中节点自动拉出详情抽屉遮挡区）。
- CI：`.github/workflows/ci.yml`（`gen_quests_rs.py --check` + lang JSON + `lint_rs.py` → `cargo sunrise-mod check` / `cargo test --lib` / `cargo sunrise-mod build` 上传 `questcore-build` artifact）。
- 预编译：`.github/workflows/precompile.yml`（GitHub Actions runner 调用官方编译服务 `/v2/mod`，轮询 release 直到 `state == "done"`；不要在本机直连 `*.workers.dev`）。
- 安装：把与预编译 `source` 的 sha256 逐字节一致的 `questcore.smod` 放到 `/sdcard/Starling/sunrise-native-mods/questcore.smod`，确保 `/sdcard/Starling/sunrise-mods.txt` 含 `mod.questcore:true`，然后在游戏内 **选项 → 模组… → 确认 QuestCore 开启 → 点 Compile → 重启游戏**。
