# 任务书 QuestCore（Sunrise / Starling 0.9.3 原生模组）

- 模组 id：`questcore`；包名：`mod-questcore`；`edition = "2024"`；依赖仅 `sunrise-mod-api`（零第三方 crate）。
- 任务定义放在 `data/questcore/quests/*.json`。由于 Starling 预编译不支持源码内联包含宏，用 `python3 tools/gen_quests_rs.py` 生成 `src/quests_gen.rs` 静态 JSON 字符串表，运行时逐个用 SDK 自带 `mod_api::serde_json` 解析：单个 JSON 损坏/字段非法/前置不存在/循环依赖只会被记录到加载报告并跳过，不影响其它任务。
- 内置 **3 章 23 个任务**（第一章 8、第二章 7、第三章 8），包含并行分支（一个前置派生出多个后续）与汇聚节点（多个前置汇入同一任务），目标类型 `craft` / `break` / `kill`，奖励 `item` / `xp`。
  每条任务 JSON 含：`id`、`chapter`、`title`、`subtitle`（阶段标题）、`short_hint`（HUD 提示，最多 2 行自动换行）、`description`（弹窗正文）、`icon`（图标物品 id）、`objective{type,target,count}`、`prerequisites`、`reward`。

## 打开方式与命令
- `/quest` 或 `/qc` 或 `/questcore`：打开任务书界面（纯客户端命令，不转发服务端）。
- 任务手册物品 `questcore:quest_book`：右键直接打开任务书；配方为 **书 + 纸** 无序合成（`data/questcore/recipe/quest_book.json`）。物品图标资源：`assets/questcore/items/quest_book.json`、`assets/questcore/models/item/quest_book.json`、`assets/questcore/textures/item/quest_book.png`。
- 键盘 `K`：打开/关闭任务书。
- `/quest track <任务id>`：追踪指定已解锁未完成任务。
- `/quest untrack`：取消追踪（无 tracked 时 HUD 不绘制）。
- `/quest claim <任务id>`：领取已完成未领奖任务的奖励（服务端发放：物品走 `give`，经验走 `give_experience_points`）。
- `/quest status`（或 `/quest help`）：在聊天中打印进度或帮助。

### 命令参数说明（修复过的一个 Bug）
Sunrise 的 `<id:string>` 是 Brigadier `StringArgumentType.string()`（Quotable）：**未加引号的单个词只能由 `[0-9A-Za-z_.+-]` 构成，不含 `:`**，所以以前 `/quest claim questcore:craft_planks` 会在冒号处被拒绝并报“参数后应有空格分隔，但发现了尾随数据”。
现在 `track` / `claim` 的任务 id 参数改为 **greedy `text`**（`<id:text>`，整行读取），并且同时注册了无参 `quest track` / `quest claim`（给出友好用法提示）。因此：
- 任务书按钮/命令一律发送**短 id**（如 `craft_planks`），服务端用 `canon_id` 自动补 `questcore:`；
- 玩家手动输入带冒号的完整 id（`questcore:craft_planks`）或带引号形式也都接受。

注意：客户端只注册了裸根命令 `quest`/`qc`/`questcore` 用来开屏，**没有**在客户端注册 `track/claim` 子分支——客户端 dispatcher 解析不了子参数时会自动把整条命令转发给服务端 dispatcher。

## 任务书界面（全屏 FTB 式）
- 上下铺满可用区，只保留 4px 必要安全边距；主画布占绝大部分空间，底栏紧凑（折叠侧栏 / 详情 / HUD折叠）。
- 左侧紧凑侧栏（88~128px，可折叠）：章节头只显示章节名与展开/折叠标记；任务行 = 状态图标（未解锁显示锁图标，其余显示任务图标）+ 标题 + 进度（`100%` / `8/10` / `0/10`）。
- 侧栏任务行**只选中/高亮/把画布定位到该节点**，不打开详情弹窗；只有**点击画布上的圆形节点**或**底栏「详情」按钮**才打开弹窗。
- 主画布：圆形节点（`DrawContext` 没有 circle/line API，圆与圆环用 `fill` 扫描线 + `quad` 扇形近似），外圈按服务端下发状态着色：未解锁灰（叠锁）、进行中蓝、可领取金、已完成绿（右下角叠勾），当前追踪节点带金色光环。
- 依赖路线：正交折线 + 箭头；已完成绿线，当前追踪任务的前置链金色高亮。
- 自动 DAG 分层布局带缓存（只按章节/目录长度重算），绘制时只画视窗内节点；支持拖动平移、滚轮/± 缩放、1:1 复位。
- 详情弹窗：图五式左右分栏（任务目标 | 任务奖励，含图标与进度文本）+ 自动换行描述 + 领取奖励 / 置顶追踪 / 返回；点弹窗外空白关闭，不误触底层。
- 触摸手势：按下只记录候选，累计位移 ≥7px 取消本次点按，<7px 且松开在同目标才触发。
- 顶部 2.5 秒回执横幅：成功绿、失败红字（服务端返回的任何非成功回执都按失败显示）。

## 右上角 HUD
- 停在屏幕右上角紧凑位置（y=6、右缘距屏右 8），**不会**为避让 K 键或原生 Back 按钮自动下移/偏移（K 键位置由玩家自行在按键设置中调整）。
- 三行：`✦ 阶段标题`（`subtitle`，无则 `title`）/ `目标中文：cur/count` / `short_hint`（自动换行最多 2 行，不越出面板）。
- 折叠态（设置 `hud_collapsed`，任务书底栏可切换）：一条细徽章，只有标题与进度。
- 设置项：`hud_shown`、`big_text`、`hud_collapsed`、`scroll_sensitivity`。
- 首次进世界发放一本任务手册（`book_given` 只发一次），服务端只发一条欢迎提示。

## 目标类型（均已对照 Sunrise SDK 源码确认）
- `craft`：`item_crafted` 钩子（`event.player: u128`、`event.stack: &ItemStack`，`stack.count()` 为本次产出数量；熔炉/锻造台/切石机不算工作台合成，SDK 文档明确说明）。
- `break`：`player_destroyed_block`（`HostSide::Server(h)` + `h.players().acting_player()`，`event.state.block()`）。
- `kill`：`living_death_post`（排除 `event.player.is_some()` 与 `minecraft:player`，击杀者取 `event.credited_player`）。
- `target` 支持普通 id（`minecraft:stone`）和标签（`#minecraft:planks`），以及用 `|` 分隔多个候选。
- 前置锁：未解锁任务不累计进度、显示未解锁；前置任务完成后其子任务自动解锁并可继续推进。

## 持久化与同步
附件 `questcore:progress` 类型 `QuestProgress`（`tracked_id`、`book_given`、`progress`、`completed`、`rewarded`、`synced_view`）：
`AttachmentCodec` + `AttachmentSyncCodec` + `copy_on_death()`（顺序：先 `serialize` 再 `sync` 最后 `copy_on_death`）。
只在状态实际变化时 `key.set(...)` + `key.sync_data(...)`；服务端判定与发奖，客户端只读同步副本（`synced_view` 下发的状态码/进度），绝不本地推断解锁/完成状态。
保存/读档会做拓扑清洗 normalize（矛盾完成项回退、未解锁进度清零、追踪目标失效自动改选）。
