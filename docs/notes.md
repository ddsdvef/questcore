# QuestCore 最终实测结论（Starling 0.9.3 / Sunrise pin 814d486a…）
1. 数据源：包内静态表 `src/quests_gen.rs`（由 `data/questcore/quests/*.json` 经 `tools/gen_quests_rs.py` 生成；预编译禁 `include!`）。引擎与内容完全分离，增删 JSON 后重跑生成器即可。
2. 附件：`r.register_attachment_type(AttachmentDescriptor::new("questcore:progress", PlayerQuestState::default).serialize(AttachmentCodec{encode,decode}).sync(AttachmentSyncCodec{encode:sync_encode,decode}).copy_on_death())`；顺序必须先 `.serialize` 再 `.copy_on_death`。
3. 附件读写：`k.get(host:&mut dyn Host, Holder::Player(p.uuid()), |v| v.clone())`、`k.set(...)`、`k.sync_data(host:&mut dyn ServerHost, holder)`；服务端 `state_set` 同时 `set` + `sync_data` 保证客户端副本立即一致。`encode/decode` 第三参数是 `&CodecContext`（引用）。
4. Capability：manifest `capabilities=["registries"]` 只是商店“可加方块/物品”提示标签，纯 `mod_api` 的附件/设置/命令/屏幕不查 capability。
5. 钩子（均已编译通过）：`item_picked_up_post(host:&mut dyn ServerHost, event)`（`player:u128`、`original:&ItemStack`、`remaining:&mut Option<ItemStack>`，实得=`original.count()-remaining.count`）；`player_destroyed_block(host:HostSide<'_>, event)`（`HostSide::Server(h)` + `h.players().acting_player()`，`event.state.block()`）；`living_death_post`（`event.kind:&str`、`event.player:Option<u128>`、`event.credited_player:Option<u128>`）；`item_crafted`（`event.player:u128`、`event.stack:&ItemStack`）。
6. HUD：`fn render_gui_post(&self, host:&dyn ClientHost, event:&mut RenderGuiPostEvent<'_>)`，画 `&mut *event.draw`（`draw.size()` 左上原点 `[w,h]`，右上角面板贴 `sw-pw-8, 6`）。
7. 屏幕：`fn screen_render_post(&self, host:&dyn ClientHost, event:&mut ScreenRenderPostEvent<'_>)`，判断 `host.mod_screen()==Some("questcore")`，字段 `event.screen.mouse:[f32;2]`；裁剪用 `draw.with_scissor(rect, &mut |d| {...})`（本 SDK 无 push_clip/pop_clip）；大字模式用 `ScaleDraw` 包装并缩放鼠标坐标。
8. 触屏输入：`screen_mouse_button_pressed_pre` / `dragged_pre`（`event.delta`）/ `button_released_pre` / `scrolled_pre` / `screen_key_pressed_pre` 均 `-> Flow`（`Flow::Cancel` 吞掉）。press 只记 `down_target`，drag 累计位移 >7px 进滚动并清空候选，release 位移小且落点仍在原 rect 且位于列表可视区才触发；动作一律入队 `PENDING_CMDS` / `CLOSE_SCREEN` 由 `client_tick_pre(&mut dyn ClientHost)` 消费。
9. 命令铁律（实测 SDK 源码）：① `Command::executes` 是 3 参闭包 `|host, _src, inv| -> Result<i32, Box<Text>>`，`executes_client` 是 2 参 `|host, _inv| -> Option<i32>`；② id 参数必须用 `<id:string>`（`word` 拒绝 `:`，报 brigadier 解析错）；③ `register_client_commands` 只注册裸 `questcore`/`qc`/`g` 开屏，**绝不**在客户端注册 `questcore track`——否则 Brigadier 本地根节点命中会截住参数或拦截转发（官方文档：Client and server branches can share a root... Only an unknown command or argument in the client dispatcher proceeds to the server）。
10. 预编译与安装：manifest `[native]` 下只放标量 `game`/`sunrise`（禁任何 list/dict 表，否则非 staged 秒拒 Refused）；Cargo 零外部依赖只留 `sunrise-mod-api`。国内手机直连 `*.workers.dev` POST 会超时，须走 GitHub Actions 调 `/v2/mod`；手机端按磁盘 `.smod` 的 `sha256[:32].arm64-v8a` 找 `starling-client/mod-builds` release 的 `<job>.json`，所以安装到 `/sdcard/Starling/sunrise-native-mods/questcore.smod` 的文件必须与送编译那份**逐字节一致**，并在 `/sdcard/Starling/sunrise-mods.txt` 加 `mod.questcore:true`。最后由用户点 **选项→模组…→Compile→重启**。

## 第二轮迭代实测与根因结论（Bug 修复 + HUD 折叠 + 分类/优先级 + 节点树）

11. **「HUD 第三步 0/5，但任务屏 0/3 未解锁、当前追踪自动」根因（实锤，非 id 或附件同步问题）**：
    - 存档附件 `players/data/<uuid>.dat` 中 `sunrise:attachments.questcore.progress.value` 落盘为 `{v:1, trk:3, dat:[1,0,3,0,0,0,0,0]}`（`done` 位图=3，即前两步已完成，`tracked=3` 第 3 步），日志也有两次「任务完成」+「自动切换追踪」——服务端与同步 codec 都是对的。
    - SDK 文档 `sunrise-mod-vocab/src/host/client_input.rs:18` 对 `playing()` 的定义是 **"Playing, with nothing over the world: in-game keys and camera effects apply."** 一打开任务屏 `playing()` 变 `false`，但 `local_player()` 依然存在。
    - 旧 `lib.rs::client_tick_pre` 在 `if host.playing() { ... } else { *g = None }` 分支里把客户端进度缓存 `CLIENT_STATE` 清成 `None`；而任务屏 `draw_screen` 用 `st.unwrap_or(&default_st)` 回落到 `PlayerQuestState::default()`（`done=[]`, `tracked=0`），于是画出 `已完成 0/3`、二三步「未解锁 / 前置未满足」和「当前追踪：自动」；关掉任务屏 `playing()` 恢复，HUD 又能读到真实副本显示第三步。
    - 帮凶：旧任务屏顶部追踪文本只读 `st.tracked_index()`（显式追踪字段，未显式写入时为 0），没有走与 HUD 相同的有效追踪解析。
12. **状态一致性修复方式（单源、同一 key、同一解析）**：
    - 客户端缓存只在 `host.local_player().is_none()`（真正离开世界）时清空；在世界里打开 Screen 时保留 `CLIENT_STATE`，附件本帧未读到时 `KeepLastKnown` 保留上次副本（纯函数 `cache_action_for_tick`）。
    - HUD（`render_gui_post`）和任务屏（`screen_render_post`）都调 `ui_state_snapshot()`（内部 `normalize_ui_state` 做 `trim_to` + `ensure_valid_tracking`），追踪解析统一走 `engine::tracked_quest_index` = `effective_tracked_index_in` = `hud_target_in`（显式追踪仅当其已解锁未完成才有效，否则回落 `auto_track_in`）。任务屏在极端首帧无副本时提示「正在同步任务进度…」而不伪造 0/3 状态。
    - 自动追踪只从 `!is_done && is_unlocked_in` 的任务里按 `(-priority, order, qi)` 选；全部完成或全锁定时为 `None`（HUD 不画）。`ensure_valid_tracking` 同时保证服务端推进完成时同步更新 `completed`（位图）与有效 `tracked`。
13. **id 规范化唯一入口**：`quest::canon_id(s)`（`trim` → 去开头 `#` → 小写 → 不含 `:` 则补 `questcore:`）。`same_id`、`normalize_id`、`find_quest` 全部委托它；`tracked_id()` 返回 `Option<String>`（统一为 `canon_id` 后的完整 id，避免自定义表定义 id 不带前缀时返回值不一致）。
14. **v2 NBT 显式字段与 v1 自动迁移**：`persist::to_compound` / `from_compound` 被 `AttachmentCodec`（`encode`/`decode`）与 `AttachmentSyncCodec`（`encode`/`decode`）同时引用，保证持久化与同步字节级同构。字段：`v=2`、`completed: List<String>`、`unlocked: List<String>`、`tracked_id: String`、`current: List<Int>`/`target: List<Int>`（与 tracked 任务对应）及 `cur: List<Compound>{id,current,target}`（每个未完成且有进度任务的明细）。反序列化只认 `id`（经 `find_quest` 规范化查找），因此重排任务定义/插入新任务不会错位；若 `v<2` 或没有 `completed` 键则走 v1 `dat`/`trk` 字节解码迁移并 `ensure_valid_tracking_in`。单测用真实 `AttachmentCodec{...}` / `AttachmentSyncCodec{...}` 函数指针配合 `CodecContext::empty()` 直接往返验证。
15. **设置项持久化（折叠状态重启保持）**：客户端通过 `host.set_setting(SettingKey, SettingValue::Toggle(bool))`（`ConfigClientHost` 文档："Persist and publish a setting, update Options > Mods, and synchronously notify its owner"）写入 `hud_collapsed`；游戏内切换时同步更新 `HUD_COLLAPSED_CACHE` 供即时渲染，`setting_bool` 读取以持久化设置为准。`hud_y_offset` 为 `SettingSpec::range(..., 0.0, 160.0, 2.0, 52.0)`，默认 52 逻辑像素避开 `horizon-touch.json` 里用户自定义的 K 按钮（中心 `[0.8638, 0.0955]`，size `0.105`）。
16. **手机触控按键链路（实测源码结论，`shopifygav222/horizon-pocket-edition-ios`）**：
    - 触控自定义按钮（`key` 填 `key.keyboard.k` / `key.keyboard.h`）在 `android_controls/single.rs` 产生 `custom_events: (token, down)`；由 `game/starling/mobile_controls/mod.rs` 的 `android_custom_token_edge` → `android_dispatch_custom_token` → `touch_key_for_mods`（`game/pocket/touch_mod_keys.rs`）处理。
    - `mods_hear_touch_key` 在 `with_user_input(true, |game| game.key_input(name, name, raw, action, modifiers))` 中把触控键发给模组：`native_key_mappings.rs::key_input` **先调 `mod_mappings_input`（模组键位映射）再调 `native_input_key`（`input_key` hook）**。因此模组键位映射 `consume_click` 和 `input_key` hook 都会收到一次触控按键。
    - **去重**：两者同时监听时一次按键会触发两次回调，用 `LAST_BOOK_TRIGGER_TICK` / `LAST_HUD_TRIGGER_TICK` 做同 tick / 3 tick 内去重（`trigger_book_toggle` / `trigger_hud_toggle`）。
17. **`KeyState::key` 只在 `!screen_open` 记 click**：`crates/horizon-client-input/src/keymapping.rs:87-96`：`KeyAction::Press | Repeat if !screen_open => { set_down(true); click() }`，即使 `context == Universal` 也一样（`dispatch` 虽因 `active()` 放行 Universal，但 `KeyState::key` 仍因 `screen_open=true` 丢弃 press）。因此打开任务屏后按 K，`consume_click` 不会再收到；`trigger_book_toggle` 必须同时由 `input_key` 触发（`input_key` 对 `key.keyboard.k` 不限 `playing()`），并由 `screen_key_pressed_pre`（`key == "key.keyboard.k"` 或 `key.keyboard.escape` → `request_close()`）保证 K/Esc 可关屏。
18. **`mouse_button_pre` 跳过合成点击**：`hooks/notes.rs:2154` 与 `window_handler.rs`：`mouse_button_pre` 只针对非 `self.client.synthetic_input.get()` 的真实 `WindowEvent::MouseInput`（"Synthetic pad/focus clicks skip both hooks"）。在 Android 触屏上直接点世界内 HUD 面板不一定产生真实鼠标按键事件（可能走触屏手势/攻击路径）。所以 HUD 折叠的主推方式是 **H 键 / 触控自定义 H 按钮（`key.keyboard.h`）/ 命令 `/qc hud`**；`mouse_button_pre` + `HUD_TOGGLE_RECTS`（`hud_hit_test`）保留给真实鼠标或开启虚拟鼠标时的 `[–]`/`[+]` 点击。同理，模组按键映射的 `consume_click` 在打开 Screen 时不累计，所以 `/qc hud` 用 `executes_client` 本地执行（无 Screen 打开的游戏内直接生效）。
19. **渲染与裁剪**：本 SDK `DrawContext` 无 `push_clip/pop_clip` 和原生 `line` API；裁剪用 `draw.with_scissor(rect, &mut |d| { ... })`（嵌套时 `ScaleDraw` 包装 `&mut dyn DrawContext` 闭包参数），连线用 `fill` 画轴对齐矩形拼成 Manhattan 折线（前置满足实线高亮、未满足虚线分段填充），文本缩放用 `text_scaled`（自定义 `fit_text_scaled` 按 `text_width * fs` 截断）。节点树只画 `TreeLayout::visible_nodes(pan, zoom, origin, canvas_rect)` 与视口相交的节点，`tree_nodes` 几何缓存只收可见节点供命中测试。
20. **Rust 编译与借用注意**：`raw_draw: &mut dyn DrawContext` 非 `Copy`，测文本宽度直接用 `let measure_ref: &dyn DrawContext = raw_draw;`（`text_width` 不需要可变借用），测完再 `ScaleDraw { inner: raw_draw, s }`；`Tag::String(canon_id(...).as_str().into())` 中的临时 String 不能跨语句借引用，先 `let cid = canon_id(...)`；`Compound` 的 `get` 键类型是 `JavaString`（用 `&"key".into()`），`Tag::String(s)` 取值用 `s.to_string_lossy()`；`Command::new` 只接受 `&'static str`，客户端带根名的字面量用 `match name` 静态展开；不要把同一文件的多处改动用并行 `edit_file` 同时提交（会发生覆盖竞争），改用一次 Python 原子脚本替换后再编译。

## 第三轮（v3）根因结论与重构要点

### 1) HUD 折叠点击无效 — 两条根因（全部实锤）
- **(a) 坐标空间 bug（v2 自己引入，已修）**：`sunrise-mod-vocab/src/host/draw.rs` 明文写 `DrawContext` 的 size/绘制坐标是 **logical GUI pixels**；`native_hooks/base.rs::cursor()` 返回 `[self.cursor.0, self.cursor.1]` 也是 GUI 像素（手机 `555×256`）。v2 的 `draw_hud` 把 `raw_draw.size()` 当物理像素又乘了一次 `s`（`px_real = sw_real - pw_real - 6`、`py_real = y_offset * s.min(1.4)`），画的东西与写进 `HUD_TOGGLE_RECTS` 的矩形都被放大 `s` 倍而错位。v3 改为：**全流程只用 GUI 像素**（`ScaleDraw` 仅用于 big_text 整体放大；`raw_draw.text_width` 即逻辑宽度；绘制矩形与命中矩形共享同一套 `ui_logic` 纯函数 `collapsed_hud_rect` / `expanded_hud_rect`，不再乘二次 `s`）。
- **(b) 触屏手指永远到不了 `mouse_button_pre`（引擎层硬限制，无法绕过）**：游戏源码 `game/starling/touch/mod.rs::touch_event_taken` 在 `self.mobile_controls_enabled()` 时把 `WindowEvent::Touch` 直接交给 `mobile_touch(...)` 并 `return true`，不走 `touch_menu_pointer` 的模拟鼠标路径；`mobile_touch` 只在 `mobile.ui.virtual_mouse` 分支里更新 `self.cursor`（虚拟鼠标），正常手指落在世界画面直接进 `mobile.controls.update` 做视角/攻击。`native_mouse_button_pre` 只在窗口真实 `WindowEvent::MouseInput`（window_handler.rs/pocket_wh.rs）触发，而窗口事件只有 `android_menu_mouse`/`pad_synthetic_event` 这类有 Screen 打开时的路径或虚拟鼠标点击才产生 → 世界里手指点 HUD，SDK 没有任何游戏内触屏坐标 hook。
- **因此 v3 方案**：HUD `[–]` / `[+]` 保留（鼠标/虚拟鼠标可点，坐标已修）；**手机主推** `H 键`（`register_key_mapping("toggle_hud", "key.keyboard.h")` → `drain_mapping_clicks` + `input_key` 双保险 3 tick 去重 `trigger_hud_toggle`）、触控自定义按钮绑 `key.keyboard.h`、或 `/qc hud` 本地命令。折叠态持久化：`SET_HUD_COLLAPSED` 经 `host.set_setting` 落盘；`hud_collapsed_setting` 改为 `resolve_hud_collapsed(setting_ok, cache)`：设置读取成功即以落盘值为准（重启后即使缓存默认 false，设置 true 仍折叠）。
- **`hud_y_offset` 默认改回 0**（`SettingSpec::range(..., 0.0)` 与 `render_gui_post` 的 `setting_f64(..., 0.0)` 同步改；默认贴右上角，重叠 K 按钮时在设置里往下微调）。

### 2) 节点树拖拽误缩放 — 根因与修复
- 根因：v2 `scroll_by` 收到滚轮就无条件 `zoom *= 1.08`；而手机触屏有两条合成 `MouseWheel` 的路径（`android_menu_touch` 的 `Gesture::Scroll(y)` → `WindowEvent::MouseWheel`；`TouchPointer::step` 的 `Pointer::Scroll` → `MouseWheel`），滚轮事件不带「触屏合成 or 真实鼠标」标记，拖动时手指滑动会被当成滚轮。
- 修复：新增纯逻辑 `ui_logic::TreeView{pan,zoom}`：`pan_by` 只改 pan 不改 zoom；`zoom_in/zoom_out/reset_zoom/set_zoom` 只由底栏 `+`/`-`/百分比按钮调用；`wheel_action(mode, dragging, ...)` 返回 `PanTree / ScrollList / ScrollSidebar / None`——树视图滚轮**只平移绝不缩放**，拖拽中一律 `None` 忽略。`pointer_drag` 只调 `pan_by`。拖拽阈值保持 >7px（`DRAG_THRESHOLD`）。

### 3) 任务屏 FTB 风格重构
- 新模块 `src/ui_logic.rs`（纯逻辑可测）：`screen_metrics(sw, sh, sidebar_collapsed)` → `panel/topbar/bottombar/sidebar/main` 矩形；`TOPBAR_H=24, BOTTOMBAR_H=20, SIDEBAR_W=96, SIDEBAR_COLLAPSED_W=30`；`detail_width(canvas_w) = clamp(canvas_w*0.31, 150, 200).min(canvas_w*0.34)`；`ViewMode{List,Tree}`、`WheelAction`、HUD 动作解析/持久化。
- `screen.rs` 全量重写：顶部极简栏（左「✦ 任务核心 · 分类 完成/总数」，右「列表/节点树/关闭」）；左侧可折叠侧栏（首字图标+名称+完成度+微条，选中金框）；底栏上下文（列表：任务数/提示/回执；树：`−` 百分比 `+` 居中 重置视图 + `当前分类 N 个节点`）；详情抽屉仅选中时出现（画布/列表右侧，宽 ≤34%，含图标标题状态描述目标前置奖励追踪关闭）。
- `pointer_up` 顺带修了一个隐藏 bug：`down_target.take()` 之后才判定 `empty_canvas_tap`，导致所有画布/A11y 点击被当成“点空白”；改成 take 之前判定。
- 测试从 10 个增至 20 个，`RUSTFLAGS="-D warnings"` 下 `cargo check` / `cargo test --lib` 零警告全过。

## 第四轮（v4）根因结论与修复要点

### 21) 节点树“只能上下平移”的真实根因（Android 触屏菜单手势只给纵向滚动）
- 代码里 `pointer_drag(dx, dy)` 一直把 `ldx/ldy` 都传给了 `pan_by`；但手机触屏在 Screen 打开、非 virtual_mouse 时走 `android_menu_touch` → `direct_pointer` 只在滑块/滚动条（`track=true`）才发鼠标拖动，否则 `TouchUi::gesture(id, p, phase)` 拖动超过 12px 后只返回 `Gesture::Scroll(dy/30.0)`（**只有 y**）→ `WindowEvent::MouseWheel{ delta: PixelDelta(0, y) }` → `screen_mouse_scrolled_pre` 只收到 `event.scroll[1]`；纯水平滑动 `dy=0` 被 `if dy.abs()>0.001` 过滤，什么都不发。所以触屏实际完全没有水平 dx。
- 修复：① `TreeView::apply_pan(dx, dy, canvas, content)` 纯函数把 dx/dy **同时**写入 pan.x/pan.y，并按布局包围盒 `TreeLayout::content_size()` 做 `clamp_pan_with`（限值 = `content*zoom + canvas`，下限 300，不再硬编码列数）；② `scroll_by(dx, dy, mouse)` 接收 `event.scroll[0]` 与 `scroll[1]`，`PanTree` 同时应用 dx/dy（横向鼠标滚轮也能平移）；③ 底栏新增 `←` / `→` 两个水平平移按钮（步长 `pan_step = canvas*0.25`），作为触屏水平平移的可靠兜底；④ 拖拽阈值仍为 7px，拖拽只改 pan 不改 zoom。

### 22) 详情抽屉重叠 / 奖励本地化 / 顶栏 Back 冲突
- 旧 `draw_detail_drawer` 固定坐标（标题 `py+9`、状态 `py+22`、星标 `py+37`、描述从 `py+40` 起）导致星标与描述挤在同一 y、标题一行被硬截断。
- 修复：新增纯函数 `ui_logic::detail_layout(start_y, limit_y, title_lines, desc_lines, obj_count, req_count, has_pri) -> DetailLayoutPos`（内部用 `detail_stack` 顺序推进 y，每项超限即 None）；顺序为 标题（最多 2 行 `wrap_cn`）→ 状态·分类·分支 → priority 星标（与状态行同行右对齐，绝不压描述）→ 描述（小屏/大字时自动从 2 行压缩，保证奖励行一定可见）→ 目标 → 前置列表（可点跳转）→ 奖励。`detail_width(canvas_w) = clamp(canvas_w*0.40, 176, 210).min(canvas_w*0.45)`（手机 457 画布 → 183，落在 180~210）。
- 顶栏右侧 [列表][节点树][关闭] 改由 `ui_logic::topbar_rects` 计算，整体内缩 `TOUCH_BACK_INSET = 56px`，避免与 Android 触控 HUD 右上角 `Back`（`b.width-53, 3, 50x36`）重叠。
- 奖励本地化：新增 `src/names.rs`（`short_id` / `name_zh`，覆盖 oak_log、stone、torch、bread、apple、zombie 等 70+ 物品/实体，未知回退短 id），`reward_text` 使用 `format!("{}×{}", name_zh(r.id), r.amount)`，经验保持「经验N」。

### 23) 选中金边不完整
- 根因：节点画在 `with_scissor(canvas_rect)` 内，贴边节点的金边被裁；`draw_node_card` 内 `border_r` 后又 `fill_r` 了左侧状态色条（压左边框）；选中金边与状态边框同层，容易被后续覆盖；且右侧详情抽屉会盖住靠右的节点。
- 修复：`tree_clip_rect(canvas)` 向四周外扩 4px 作为 scissor 与 `visible_nodes` 裁剪视口；`border_thick_r` 四边闭合、线宽 ≥2px（`SELECTED_BORDER_W = 2.5` + 4px 柔光外圈）；选中金边移到 `with_scissor` 之外、**所有节点/边框/状态条之后最后绘制**；状态色条改从边框内侧 `r[0]+1` 起画不压左边框；`draw_node_card` 不再自己画选中边框；点选节点后 `ensure_selected_node_visible` 用纯几何 `ensure_rect_visible(node_rect, canvas 减去详情宽, margin=4)` 自动把节点拉出抽屉遮挡区。

### 24) 手机双指缩放 — SDK 能力调研结论（如实说明：不支持）
- `/tmp/s093_hooks.txt` 里屏幕输入 hook 只有 `screen_mouse_button_pressed_pre / released_pre / screen_mouse_dragged_pre / screen_mouse_moved_pre / screen_mouse_scrolled_pre / screen_pointer_motion / screen_char_typed_pre / screen_key_*`，全部是单指针。
- `ScreenView` 只有单个 `mouse: [f32; 2]`，没有第二指坐标 / pointer id / touch 列表；`ScreenMouseMovedPreEvent{delta:[f32;2]}`、`ScreenMouseDraggedPreEvent{delta:[f32;2]}` 都是单指针增量；`screen_pointer_motion` 需要本 mod Screen 主动 `set_pointer_grab`，且只有相对位移；`TouchPointer` 是单 `finger: Option<u64>`。
- 因此 **不伪造双指手势**：保留底栏 `− / 百分比 / +` 缩放按钮与滚轮（树视图滚轮只平移、绝不缩放、拖拽中忽略），并新增 `← / →` 水平平移按钮。交付说明里如实告知此 SDK 限制。

### 25) FTB 式任务分支
- `QuestDef` 新增 `branch: &'static str`、`optional: bool`；`gen_quests_rs.py` 解析并生成这两个字段（旧 JSON 缺省为 `""` / `false`，完全向后兼容）。`quest::branch_label`（main→主线、combat→战斗支线、explore→探索支线、merge→汇合）与 `quest::lane_of`（branch 为空退回 category）。
- `tree.rs` 布局改为「分支泳道 + 前置深度」：`y = MARGIN + lane_rank(lane) * (NODE_H + LANE_GAP)`（main/combat/explore/merge 自上而下），`x = MARGIN + depth * COL_STEP`，同 (深度, 泳道) 内按 priority 降序/order 排并避让；显式 `position` 依旧优先；`TreeEdge` 新增 `optional`（目标为可选支线 → 虚线/淡色）与 `cross_branch`；`TreeLayout::content_size()` 给出内容包围盒用于平移 clamp。
- 连线按目标分支着色（main 青、combat 橙、explore 绿、merge 紫），可选/未满足为虚线；节点卡片底部显示 `可选 · 分支 · 分类`，可选支线有「可选」小标签；详情抽屉状态行显示 `状态 · 分类 · 分支 · 可选支线`；列表行信息显示分支与可选。
- 示例任务扩到 7 个（见 README 表）：主线 4 个、战斗支线 2 个、可选探索 1 个、可选汇合 1 个（汇合同时依赖 `mine_stone` + `kill_zombies`，产生跨分支前置边）。
