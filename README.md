# QuestCore — 通用任务核心模组（Starling 0.9.3 / Minecraft 26.3）

纯 `mod_api` 原生模组（`side = "both"`，**无** mixin / internals / bridge / loop），面向整合包作者的**引擎与内容分离**任务系统。

## 特性

- **纯附件进度持久化**：`questcore:progress` 注册在玩家附件上，`serialize` 落盘、`sync` 自动同步到客户端副本、`copy_on_death` 死亡不掉进度。
- **右上角任务 HUD**（`render_gui_post` 画在 `event.draw`）：
  - 当前追踪任务标题
  - 每个目标的进度 `x/y` 与细进度条
  - 一行（最多两行自动换行）任务描述
- **服务端权威推进**：支持 `collect`（拾取）、`break`（破坏方块）、`kill`（击杀实体）、`craft`（合成）四类目标，精确 id 与 `#tag`（物品/方块/实体标签）都支持。
- **前置依赖与奖励**：`requires` 前置任务全部完成才解锁；完成后立即发放物品奖励（`item`）与经验（`xp`），只发一次。
- **触屏优先任务书界面**（`screen_render_post` + `with_scissor` 裁剪）：
  - 列表展示全部任务的图标、标题、`未解锁 / 进行中 / 已完成` 状态徽章、进度条、奖励与前置提示
  - 点击已解锁任务行 → 切换追踪；锁定任务给出缺少的前置提示横幅
  - `press` / `drag` / `release` 分离：手指按下只记候选，拖动超过 7px 进入滚动不触发点击，松手仍在原目标上才执行
  - 顶部实时回执横幅（约 3 秒消失）、大字模式开关、取消追踪按钮
- **命令与快捷键**：
  - `/g`、`/qc`、`/questcore`（客户端 `executes_client`）：打开任务书
  - `/questcore track <id>`：追踪指定任务（如 `/questcore track mine_stone` 或 `/questcore track questcore:mine_stone`）
  - `/questcore untrack`：取消追踪
  - `/questcore progress`：聊天栏打印当前进度
  - `/questcore list`：聊天栏列出所有任务及状态
  - 键盘 `K` 键：快速开关任务书

## 任务内容与引擎分离

引擎（`src/lib.rs` / `src/engine.rs`）不内嵌任何具体任务文案或数值；任务内容放在 `data/questcore/quests/*.json`。

每个 JSON 文件定义一个任务：

```json
{
  "id": "questcore:collect_logs",
  "order": 10,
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
- `id`：`namespace:path`，命令里可省略默认前缀 `questcore:`。
- `order`：任务列表与自动追踪的排序依据（数字越小越靠前）。
- `requires`：前置任务 id 数组，全部完成后才解锁。
- `objectives[].type`：`collect`（拾取物品）/ `break`（破坏方块）/ `kill`（击杀生物）/ `craft`（合成物品）。
- `objectives[].match`：资源 id 或 `#命名空间:标签`（如 `#minecraft:logs`、`#minecraft:swords`）。
- `rewards`：`{"type":"item","id":"...","count":N}` 或 `{"type":"xp","points":N}`。

**修改任务后**：运行 `python3 tools/gen_quests_rs.py` 重新生成静态表 `src/quests_gen.rs`（遵守官方预编译禁用 `include!` 的规则），然后 `cargo check` / `cargo test --lib` / CI 构建即可。

## 构建与安装

1. 本地自检（需要 `.sunrise/sdk/api` 指向 Sunrise SDK）：
   ```bash
   python3 tools/gen_quests_rs.py --check
   cargo check
   cargo test --lib
   ```
2. 推送到 GitHub 后，Actions 的 `build` 工作流产出 `questcore-build` artifact（内含 `questcore.smod`）。
3. 将 `questcore.smod` 提交到 Starling 预编译服务（或运行 Actions 的 `precompile` 工作流）。
4. 预编译状态 `done` 后，把**字节完全一致**的 `questcore.smod` 放到：
   `/sdcard/Starling/sunrise-native-mods/questcore.smod`
   并在 `/sdcard/Starling/sunrise-mods.txt` 加上 `mod.questcore:true`。
5. 进游戏：**选项 → 模组… → 确认开启 QuestCore → 点 Compile → 重启游戏**。
