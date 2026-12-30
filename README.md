# 任务书 QuestCore（Sunrise / Starling 0.9.3 原生模组）

- 模组 id：`questcore`；包名：`mod-questcore`；`edition = "2024"`；依赖仅 `sunrise-mod-api`（零第三方 crate）。
- 任务定义放在 `data/questcore/quests/*.json`。由于 Starling 预编译不支持源码内联包含宏，用 `python3 tools/gen_quests_rs.py` 生成 `src/quests_gen.rs` 静态 JSON 字符串表，运行时逐个用 SDK 自带 `mod_api::serde_json` 解析：单个 JSON 损坏/字段非法/前置不存在/循环依赖只会被记录到加载报告并跳过，不影响其它任务。
- 层级：**章节组 group → 章节 chapter → 任务 quest**。内置 **3 个章节组 / 4 个章节 / 32 个任务**（每章 8 个）：
  - 第一章 · 新手启程（初入荒野 8 + 石器时代 8）
  - 第二章 · 猎魔试炼（夜之试炼 8）
  - 第三章 · 地下探险（深岩宝藏 8）
  包含并行分支（一个前置派生出多个后续）与汇聚节点（多个前置汇入同一任务），目标类型 `craft` / `break` / `kill` / `submit_item` / `smelt` / `fish` / `place_block` / `sleep` / `dimension` / `tame` / `enchant` / `trade`，奖励 `item` / `xp` / `random`。
  每条任务 JSON 含：`id`、`group`、`chapter`、`title`、`subtitle`（阶段标题）、`short_hint`（HUD 提示，最多 2 行自动换行）、`description`（弹窗正文）、`icon`（图标物品 id）、`objective{type,target,count}`、`prerequisites`、`reward`。

## 打开方式与命令
- `/quest` 或 `/qc` 或 `/questcore`：打开任务书界面（纯客户端命令，不转发服务端）。
- 任务手册物品 `questcore:quest_book`：右键直接打开任务书；配方为 **书 + 纸** 无序合成（`data/questcore/recipe/quest_book.json`）。物品图标资源：`assets/questcore/items/quest_book.json`、`assets/questcore/models/item/quest_book.json`、`assets/questcore/textures/item/quest_book.png`。
- 键盘 `K`：打开/关闭任务书。
- `/quest track <任务id>`：追踪指定已解锁未完成任务。
- `/quest untrack`：取消追踪（无 tracked 时 HUD 不绘制）。
- `/quest claim <任务id>`：领取已完成未领奖任务的奖励（服务端发放：物品走 `give`，经验走 `give_experience_points`，随机奖励按权重抽取后逐个 `give`）。
- `/quest submit <任务id>`：提交物品型任务（`objective.type = submit_item`）：服务端先校验已解锁未完成 + 背包里 `target`（物品 id 或 `#tag`）总数 ≥ `count`，再按格扣除（不足则红字拒绝，绝不部分扣除），然后标记目标达成、解锁后续，最后仍需手动 `/quest claim` 领奖。
- `/quest status`（或 `/quest help`）：在聊天中打印进度或帮助。

### 命令参数说明（修复过的一个 Bug）
Sunrise 的 `<id:string>` 是 Brigadier `StringArgumentType.string()`（Quotable）：**未加引号的单个词只能由 `[0-9A-Za-z_.+-]` 构成，不含 `:`**，所以以前 `/quest claim questcore:craft_planks` 会在冒号处被拒绝并报“参数后应有空格分隔，但发现了尾随数据”。
现在 `track` / `claim` 的任务 id 参数改为 **greedy `text`**（`<id:text>`，整行读取），并且同时注册了无参 `quest track` / `quest claim`（给出友好用法提示）。因此：
- 任务书按钮/命令一律发送**短 id**（如 `craft_planks`），服务端用 `canon_id` 自动补 `questcore:`；
- 玩家手动输入带冒号的完整 id（`questcore:craft_planks`）或带引号形式也都接受。

注意：客户端只注册了裸根命令 `quest`/`qc`/`questcore` 用来开屏，**没有**在客户端注册 `track/claim` 子分支——客户端 dispatcher 解析不了子参数时会自动把整条命令转发给服务端 dispatcher。

## 任务书界面（全屏 FTB 式）
- **顶部安全区**（`TOP_SAFE = 42`，随大字模式缩放）：实机测得上排原生按钮（左上 H/... 与右上 Back）下沿约在 40px，因此面板/侧栏/画布整体从 42px 以下开始；安全区内居中显示当前「章节组 · 章节」标题（左右各 ≥40px）。回执横幅也在安全区下方，不遮标题。注意 HUD 仍在右上 `y=6`（`hud::HUD_TOP_Y`），与这里的安全区互不影响。
- 上下铺满可用区，只保留 4px 必要安全边距；主画布占绝大部分空间，底栏紧凑（折叠侧栏 / 详情 / HUD折叠）。
- 左侧紧凑侧栏（88~132px，可折叠）：**只列章节组和章节**，绝不列单个任务。
  - 组头：`▾/▸ 组名 + 完成数/总数`，点击折叠/展开该组（不切章节、不弹窗）。
  - 章节行：章节图标 + 章节名 + `完成数/总数`，颜色按章节汇总状态；**点击章节行 = 切换右侧画布到该章节的任务节点图**（唯一入口），并重置平移为自动居中；绝不弹详情弹窗。
- 主画布：当前章节内多个圆形任务节点（`DrawContext` 没有 circle/line API，圆与圆环用 `fill` 扫描线 + `quad` 扇形近似）。
  - 外圈状态环：未解锁灰 / 进行中蓝 / 可领取金 / 已完成绿（右下角叠勾徽章）；当前追踪节点带金色光环；选中节点白色外圈。
  - **未解锁节点保留物品图标**，只在右下角叠小锁徽章（不替换成大锁头）。
  - 节点下方两行：标题 + 进度（`100%` / `8/10` / `0/10`）。
- 依赖路线：**运输带/传送带风格**——细底带 + 两侧弱挡边 + 沿通路方向连续的人字形箭头 + 末端箭头；已完成绿、当前追踪链金、未完成灰（`BELT_DONE` / `BELT_TRACKED` / `BELT_PENDING`）。
  - 走线是**两点直连**（`direct_ports`）：按两节点连线方向在各自**圆周边缘**取端口，一条直线/斜线直达，**不拐直角、不画圆形接头块**；跨行/跨层直接斜连。
  - 间距 24/16（`GAP_X=24` / `GAP_Y=16`，旧 16/8 时直连会压标签）+ 每层按「父节点所在行的重心」排序（`chapter_world_layout`），保证四章全部直连线不穿其它节点圆、不压其它节点标签（单测 `direct_edges_clear_other_nodes_and_labels` 锁住）。
  - 节点标签宽度封顶 `NODE_LABEL_W=44`（世界 px），字号跟 `node_scale` 一起缩放，zoom<1 时文字变小而不是相对变大，避免缩小时又撞上斜线。
  - 人字箭头沿带子方向（尖端指向目标），间距随带宽（`width*1.7`，夹在 9~16px）；末端箭头放在目标端口前一个箭头距离，不压节点文字。
  - 切章时自动适配缩放（`UiState::fit_zoom`，只缩小不放大，上限 1.0），保证整章节点图落在主区内；1:1 按钮仍可手动复位到 1.0。开屏（`clear_transient_on_open`）同样按当前章节自动适配一次。
- 自动 DAG 分层布局带缓存（只按章节/目录长度重算），绘制时只画视窗内节点。
- 平移/缩放：
  - **滑动/滚轮 = 平移画布**（`screen_mouse_scrolled_pre` -> `UiState::on_scroll`）：按 `scroll` delta 更新 `pan_x/pan_y`，乘 `scroll_sensitivity`（`PAN_SCROLL_STEP=34`），**不再触发缩放**；侧栏滚动仍只滚列表。
  - 鼠标/单指拖动（`screen_mouse_dragged_pre`，累计位移 ≥7px 才算平移，<7px 仍算点击）；水平与垂直 delta 都更新 `pan[0]`/`pan[1]`。
  - **按轴去重**：滑动只占用真正非零的那个轴（`DownCandidate.scrolled_x/scrolled_y`），另一轴仍可拖动平移（旧实现一个轻微竖向滑动就会把横向拖动一起吞掉）。
  - **down 缺失兜底**：触摸拖动前若没收到 press（`down = None`），主区内直接按 delta 平移；落在缩放/回中/底栏按钮上不平移，也绝不弹详情。
  - 滑动/拖动 ≥7px 会取消本次点按，松手不会误开详情弹窗。
  - **缩放只由右下角 − / 1:1 / + 按钮负责**（以画布中心为不动点），1:1 同时复位缩放与平移。
  - 画布左下角是**十字平移按钮组**：`↑ ↓ ← →` 四向按钮 + 中心 `◎` 回中，紧凑十字排布（`18*ts` 方块 + `2*ts` 间隔，整体约 58px），不挡节点；每次点击按固定步长平移 `pan`（`PAN_BTN_STEP=32`，乘 `scroll_sensitivity`），`◎` 把 pan 归零回到自动居中；点击按钮不会打开节点弹窗，按钮上拖动也不平移。
- 详情弹窗：左右分栏（任务目标 | 任务奖励，两框等高 58*ts）+ 自动换行描述 + 领取奖励 / 置顶追踪 / 返回；只有**点击画布圆形节点**或**底栏「详情」按钮**才打开；点弹窗外空白关闭，不误触底层。
  - 奖励区：图标在左上（16*ts），文字列从图标右侧起；奖励内容 / 池子说明 /「（已领取）」全部从文字列 x 开始按行排列，**绝不压图标**（单测 `popup_reward_flag_never_overlaps_item_icon` 锁住）。
  - 所有奖励与回执文字都用 `label_of_item_id` 转中文（如「苹果 x4」），**不出现 `minecraft:` 原始 id**（单测 `reward_texts_never_leak_raw_minecraft_ids` 锁住）。
  - 按钮文案：普通任务「领取奖励」/ 已领「已领取」；`submit_item` 任务已解锁未完成时显示「**提交物品**」（发 `/quest submit <短id>`），提交后变「领取奖励」。
- 触摸手势：按下只记录候选，累计位移 ≥7px 取消本次点按，<7px 且松开在同目标才触发。
- **双指缩放：平台不支持**。Sunrise SDK 的屏幕输入钩子只有单指针（`screen_mouse_button_pressed/dragged/released_pre`、`screen_mouse_scrolled_pre`、`screen_mouse_moved_pre`），底层的 `TouchPointer` 只跟踪第一根手指，没有多指/捏合钩子；因此缩放只由右下角 − / 1:1 / + 按钮负责，不伪造手势。
- 顶部 2.5 秒回执横幅：成功绿、失败红字（服务端返回的任何非成功回执都按失败显示）。

## 右上角 HUD
- 停在屏幕右上角紧凑位置（y=6、右缘距屏右 8），**不会**为避让 K 键或原生 Back 按钮自动下移/偏移（K 键位置由玩家自行在按键设置中调整）。
- 三行：`✦ 阶段标题`（`subtitle`，无则 `title`）/ `目标中文：cur/count` / `short_hint`（自动换行最多 2 行，不越出面板）。
- 折叠态（设置 `hud_collapsed`，任务书底栏可切换）：一条细徽章，只有标题与进度。
- 设置项：`hud_shown`、`big_text`、`hud_collapsed`、`scroll_sensitivity`。
- 首次进世界发放一本任务手册（`book_given` 只发一次），服务端只发一条欢迎提示。

## 目标类型（均已对照 Sunrise SDK 源码确认，只接能可靠归属到玩家的钩子）
- `craft`：`item_crafted` 钩子（`event.player: u128`、`event.stack: &ItemStack`，`stack.count()` 为本次产出数量；熔炉/锻造台/切石机不算工作台合成，SDK 文档明确说明）。
- `break`：`player_destroyed_block`（`HostSide::Server(h)` + `h.players().acting_player()`，`event.state.block()`）。
- `kill`：`living_death_post`（排除 `event.player.is_some()` 与 `minecraft:player`，击杀者取 `event.credited_player`）。
- `submit_item`：`/quest submit <id>` 服务端校验背包并扣除物品（见上）。
- `smelt`（别名 `smelt_item` / `item_smelted`）：`item_smelted`（`HostSide::Server` 才计，`event.player.uuid()`，`event.stack.item()` × `event.amount_removed`）。
- `fish`（别名 `item_fished`）：`item_fished`（`event.player` 是 UUID，遍历 `event.drops` 的 `ItemStackView` 逐个累加数量）。
- `place_block`（别名 `place` / `entity_place`）：`entity_place`（`event.placer: Option<EntityRef>` 经 `placer.uuid(host)` 得 UUID 并用 `host.player(uuid)` 确认是玩家；末影人/雪傀儡等非玩家放置不计；一次放置事件计 1）。
- `sleep`（别名 `player_bed_leave`）：`player_bed_leave`（**排除 `wake_immediately`**——死亡/床丢失/模组强制唤醒；用 `player.level(host)` 取关卡 `day_time(host) / 24000` 作为世界天数，同一天同一任务只计一次，`sleep_day` 随附件落盘，改时间/反复起床刷不了进度）。
- `dimension`（别名 `player_changed_dimension`）：`player_changed_dimension`（跨维度传送落地只触发一次，`event.to` 规范化为 `minecraft:the_nether` 之类；天然不需节流、不写附件除非进度变化）。
- `tame`（别名 `animal_tame`）：`animal_tame`（`event.tamer` 是 UUID，`event.kind` 为实体类型）。
- `enchant`（别名 `enchant_item`）：`enchant_item`（`event.player` 是 UUID，`event.item` 为附魔后成品，一次计 1）。
- `trade`（别名 `villager_trade`）：`trade_with_villager`（玩家取 `host.players().acting_player()`，`event.offer.result` 物品 id 与 `event.kind` 商人类型都作为候选）。
- **未实现（钩子无法可靠归属到玩家）**：`eat/consume_item`（`living_entity_use_item_finish` 的 `entity` 是 `Option<i32>` 网络实体 id，没有可靠的「id → 玩家 UUID」映射；且 side=both 会在客户端重复触发）、`breed`（`entity_breed` 只有 parent/partner/child，无玩家字段）、`place_block` 走 `block_on_place`（无玩家字段，已改用 `entity_place`）。
- `target` 支持普通 id（`minecraft:stone`）、标签（`#minecraft:planks`）、用 `|` 分隔多个候选，以及 `*` 通配（任意物品 / 任意渔获 / 任意交易 / 任意附魔）。
- 目标名走 `objective_label(kind, target)`：`sleep` 显示「睡到天亮」、`*` 显示「任意交易 / 任意渔获 / 任意物品」等，绝不泄漏 `minecraft:` 原始 id。
- 前置锁：未解锁任务不累计进度、显示未解锁；前置任务完成后其子任务自动解锁并可继续推进。

## 持久化与同步
附件 `questcore:progress` 类型 `QuestProgress`（`tracked_id`、`book_given`、`progress`、`completed`、`rewarded`、`sleep_day`、`synced_view`，存档格式 `FORMAT_VERSION = 3`，旧 v2/v1 存档缺 `sleep_day` 时默认空并自动 normalize）：
`AttachmentCodec` + `AttachmentSyncCodec` + `copy_on_death()`（顺序：先 `serialize` 再 `sync` 最后 `copy_on_death`）。
只在状态实际变化时 `key.set(...)` + `key.sync_data(...)`；服务端判定与发奖，客户端只读同步副本（`synced_view` 下发的状态码/进度），绝不本地推断解锁/完成状态。
保存/读档会做拓扑清洗 normalize（矛盾完成项回退、未解锁进度清零、追踪目标失效自动改选）。
