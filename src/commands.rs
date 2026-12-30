//! 命令注册与分发。
//!
//! 命令路由规则（源码依据 `hooks/register_client_commands.rs`）：
//! “Client and server branches can share a root... Only an unknown command or argument
//! in the client dispatcher proceeds to the server.”
//! 因此：
//! - 客户端只注册裸根 `quest` / `qc` / `questcore`（本地直接打开任务书屏幕）；
//! - 绝不在客户端注册 `quest track` 等子分支，避免本地根节点截住子命令参数；
//! - 服务端注册完整 `quest ...` 与 `questcore ...`，玩家输入 `/quest track xxx` 时客户端解析失败自动转发服务端。
//!
//! 参数解析依据（`crates/sunrise-mod-vocab/src/command/types.rs`、`hooks/register_commands.rs`）：
//! - `string` 是 Brigadier `StringArgumentType.string()`（Quotable）：一个未加引号的词只能由
//!   `[0-9A-Za-z_.+-]` 构成，**不含 `:`**；未加引号的 `questcore:craft_planks` 会在 `:` 处被拒并报
//!   “参数后应有空格分隔，但发现了尾随数据”。加引号虽能读到完整字符串，但按钮路径无法加引号。
//! - `text` 是 Brigadier greedy string（“the rest of the line, last”），整行读取并交付
//!   `CommandArgumentValue::String`，同时接受短 id（`craft_planks`）与带冒号全 id
//!   （`questcore:craft_planks`）以及带引号输入。
//! - 故 `track` / `claim` 的任务 id 参数改用 `<id:text>`，并同时注册无参 usage（`quest claim`）
//!   以便给出友好用法提示，不再出现聊天栏语法报错。
//! - 客户端按钮/命令一律发送短 id（服务端 `canon_id` 自动补 `questcore:`），对玩家手动输入的全
//!   id 也兼容。

use mod_api::{
    ClientCommandRegistration, ClientHost, Command, CommandArgumentValue, CommandInvocation,
    CommandRegistration, CommandSource, RegisterClientCommandsEvent, RegisterCommandsEvent,
    ServerHost, Text,
};

use crate::quest_def::canon_id;
use crate::server;

fn arg_str(inv: &CommandInvocation, name: &str) -> Option<String> {
    match inv.argument(name) {
        Some(CommandArgumentValue::String(s)) => Some(s.clone()),
        Some(CommandArgumentValue::Id(id)) => Some(id.as_str().to_string()),
        Some(CommandArgumentValue::ResourceOrTag { tag, id }) => {
            Some(if *tag { format!("#{id}") } else { id.as_str().to_string() })
        }
        _ => None,
    }
}

/// 把玩家输入的 id 规范成任务目录里的 canonical 形式：
/// 去首尾空白与成对引号、只取第一个空白分隔的词（greedy `text` 可能带上多余词）、
/// 再交给 `canon_id`（无命名空间自动补 `questcore:`，转小写）。
pub fn normalize_cmd_id(raw: &str) -> String {
    let mut s = raw.trim();
    loop {
        let bytes = s.as_bytes();
        if bytes.len() >= 2
            && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
                || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
        {
            s = s[1..s.len() - 1].trim();
            continue;
        }
        break;
    }
    let token = s.split_whitespace().next().unwrap_or("");
    canon_id(token)
}

fn err_text(msg: impl Into<String>) -> Box<Text> {
    let m = msg.into();
    let full = if m.contains("[任务]") || m.contains("[QuestCore]") { m } else { format!("[任务] {m}") };
    Box::new(Text::literal(full))
}

const USAGE_HINT: &str =
    "§b[QuestCore] 用法：/quest 打开任务书 | /quest track <任务id>（如 craft_planks 或 questcore:craft_planks）| /quest untrack 取消追踪 | /quest claim <任务id> 领奖 | /quest submit <任务id> 提交物品 | /quest status 查看进度";

pub fn run_server_cmd(
    host: &mut dyn ServerHost,
    _src: &CommandSource,
    inv: &CommandInvocation,
) -> Result<i32, Box<Text>> {
    let Some(player) = inv.player() else {
        return Err(err_text("[QuestCore] 请由玩家执行此命令"));
    };
    let sub = inv.literals.get(1).map(String::as_str).unwrap_or("");
    let result: Result<String, String> = match sub {
        "track" => {
            let raw = arg_str(inv, "id").map(|s| normalize_cmd_id(&s)).unwrap_or_default();
            if raw.is_empty() {
                Err("用法：/quest track <任务id>（如 craft_planks 或 questcore:craft_planks）".to_string())
            } else {
                server::cmd_track(host, player, Some(&raw))
            }
        }
        "untrack" => Ok(server::cmd_untrack(host, player)),
        "claim" => {
            let raw = arg_str(inv, "id").map(|s| normalize_cmd_id(&s)).unwrap_or_default();
            if raw.is_empty() {
                Err("用法：/quest claim <任务id>；在任务书里打开任务详情点「领取奖励」会自动带上".to_string())
            } else {
                server::cmd_claim(host, player, &raw)
            }
        }
        "submit" => {
            let raw = arg_str(inv, "id").map(|s| normalize_cmd_id(&s)).unwrap_or_default();
            if raw.is_empty() {
                Err("用法：/quest submit <任务id>（如 submit_logs 或 questcore:submit_logs）".to_string())
            } else {
                server::cmd_submit(host, player, &raw)
            }
        }
        "status" | "list" | "progress" => Ok(server::cmd_status(host, player)),
        "" | "help" => Ok(USAGE_HINT.to_string()),
        other => Err(format!("未知子命令 '{other}'，输入 /quest help 查看用法")),
    };
    match result {
        Ok(msg) => {
            if !msg.is_empty() {
                let _ = player.tell(host, Text::literal(msg));
            }
            Ok(1)
        }
        Err(e) => {
            Err(err_text(format!("{e}")))
        }
    }
}

/// 每个根命令注册的 usage 列表（单测据此核对不再使用 `<id:string>`）。
pub fn server_usage_specs(root: &str) -> Vec<String> {
    vec![
        format!("{root}"),
        format!("{root} track"),
        format!("{root} track <id:text>"),
        format!("{root} untrack"),
        format!("{root} claim"),
        format!("{root} claim <id:text>"),
        format!("{root} submit"),
        format!("{root} submit <id:text>"),
        format!("{root} status"),
        format!("{root} help"),
    ]
}

pub fn register_server(event: &mut RegisterCommandsEvent<'_>) {
    // Command::new(usage: &str) 内部转 owned（见 command/types.rs）
    let roots: [&'static str; 2] = ["quest", "questcore"];
    for root in roots {
        for spec in server_usage_specs(root) {
            let reg: CommandRegistration = Command::new(&spec).executes(run_server_cmd);
            event.commands.push(reg);
        }
    }
}

pub fn register_client(event: &mut RegisterClientCommandsEvent<'_>) {
    // 只注册裸根命令开屏；不注册子命令，子命令原样转发给服务端
    let specs: [&'static str; 3] = ["quest", "qc", "questcore"];
    for spec in specs {
        let reg: ClientCommandRegistration = Command::new(spec).executes_client(open_screen_client);
        event.commands.push(reg);
    }
}

fn open_screen_client(host: &mut dyn ClientHost, _inv: &CommandInvocation) -> Option<i32> {
    if host.local_player().is_none() {
        return None;
    }
    // 与任务手册同一入口：清理上一次的点击候选与回执横幅，并同步目录默认值。
    // 附件由服务端同步广播，客户端开屏时只读快照，不额外发命令。
    crate::open_quest_screen(host);
    Some(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmd_id_normalizes_short_colon_and_quoted_forms() {
        // 短 id（客户端按钮路径）
        assert_eq!(normalize_cmd_id("craft_planks"), "questcore:craft_planks");
        // 完整带冒号 id（玩家手动输入）
        assert_eq!(normalize_cmd_id("questcore:craft_planks"), "questcore:craft_planks");
        assert_eq!(normalize_cmd_id(" QuestCore:Mine_Stone "), "questcore:mine_stone");
        // 带引号与多余尾随词（text 参数整行读取）
        assert_eq!(normalize_cmd_id("\"questcore:craft_planks\""), "questcore:craft_planks");
        assert_eq!(normalize_cmd_id("'craft_planks'"), "questcore:craft_planks");
        assert_eq!(normalize_cmd_id("questcore:craft_planks extra"), "questcore:craft_planks");
        assert_eq!(normalize_cmd_id("   "), "");
    }

    #[test]
    fn claim_and_track_use_greedy_text_not_quotable_string() {
        for root in ["quest", "questcore"] {
            let specs = server_usage_specs(root);
            let claim = specs.iter().filter(|s| s.contains(" claim")).collect::<Vec<_>>();
            let track = specs.iter().filter(|s| s.contains(" track")).collect::<Vec<_>>();
            assert!(claim.len() >= 2, "claim 应同时注册无参与带参 usage");
            assert!(track.len() >= 2, "track 应同时注册无参与带参 usage");
            for spec in &specs {
                assert!(
                    !spec.contains("<id:string>"),
                    "id 参数不得使用不含冒号的 Quotable string：{spec}"
                );
                if spec.contains("<id:") {
                    assert!(spec.contains("<id:text>"), "id 参数应使用 greedy text：{spec}");
                }
            }
            // 无参 usage 与带参 usage 都精确存在
            assert!(specs.contains(&format!("{root} claim")));
            assert!(specs.contains(&format!("{root} claim <id:text>")));
            assert!(specs.contains(&format!("{root} track")));
            assert!(specs.contains(&format!("{root} track <id:text>")));
        }
    }

    #[test]
    fn help_text_mentions_short_and_colon_id() {
        assert!(USAGE_HINT.contains("craft_planks"));
        assert!(USAGE_HINT.contains("questcore:craft_planks"));
    }
}
