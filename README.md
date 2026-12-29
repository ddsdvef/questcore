# 任务书 QuestCore（Sunrise / Starling 0.9.3 原生模组）

- 模组 id：`questcore`；包名：`mod-questcore`；`edition = "2024"`；依赖仅 `sunrise-mod-api`（零第三方 crate）。
- 任务定义放在 `data/questcore/quests/*.json`。由于 Starling 预编译不支持源码内联包含宏，用 `python3 tools/gen_quests_rs.py` 生成 `src/quests_gen.rs` 静态 JSON 字符串表，运行时逐个用 SDK 自带 `mod_api::serde_json` 解析：单个 JSON 损坏/字段非法/前置不存在/循环依赖只会被记录到加载报告并跳过，不影响其它任务。

## 打开方式与命令
- `/quest` 或 `/qc` 或 `/questcore`：打开任务书界面（纯客户端命令，不转发服务端）。
- 任务手册物品 `questcore:quest_book`：右键直接打开任务书；配方为 **书 + 纸** 无序合成（`data/questcore/recipe/quest_book.json`）。
- 键盘 `K`：切换任务书（`input_key`）。
- `/quest track <id>`：追踪指定已解锁未完成任务。
- `/quest untrack`：取消追踪（无 tracked 时 HUD 不绘制）。
- `/quest claim <id>`：领取已完成未领奖任务的奖励（服务端发放：物品走 `give`，经验走 `give_experience_points`）。
- `/quest status`（或 `/quest help`）：在聊天中打印进度或帮助。

注意：客户端只注册了裸根命令 `quest`/`qc`/`questcore` 用来开屏，**没有**在客户端注册 `track/claim` 子分支——客户端 dispatcher 解析不了子参数时会自动把整条命令转发给服务端 dispatcher。

## 目标类型（均已对照 Sunrise SDK 源码确认）
- `craft`：`item_crafted` 钩子（`event.player: u128`、`event.stack: &ItemStack`，`stack.count()` 为本次产出数量；熔炉/锻造台/切石机不算工作台合成，SDK 文档明确说明）。
- `break`：`player_destroyed_block`（`HostSide::Server(h)` + `h.players().acting_player()`，`event.state.block()`）。
- `kill`：`living_death_post`（排除 `event.player.is_some()` 与 `minecraft:player`，击杀者取 `event.credited_player`）。
- `target` 支持普通 id（`minecraft:stone`）和标签（`#minecraft:planks`），以及用 `|` 分隔多个候选。

## 持久化与同步
附件 `questcore:progress` 类型 `QuestProgress`（`tracked_id: Option<String>`、`progress: BTreeMap<String, u32>`、`completed: BTreeSet<String>`、`rewarded: BTreeSet<String>`）：
`AttachmentCodec` + `AttachmentSyncCodec` + `copy_on_death()`（顺序：先 `serialize` 再 `sync` 最后 `copy_on_death`）。
只在状态实际变化时 `key.set(...)` + `key.sync_data(...)`；服务端判定与发奖，客户端只读同步副本。
