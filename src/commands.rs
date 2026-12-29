//! 命令注册与分发。
//!
//! 命令路由规则（源码依据 `hooks/register_client_commands.rs`）：
//! “Client and server branches can share a root... Only an unknown command or argument
//! in the client dispatcher proceeds to the server.”
//! 因此：
//! - 客户端只注册裸根 `quest` / `qc` / `questcore`（本地直接打开任务书屏幕）；
//! - 绝不在客户端注册 `quest track` 等子分支，避免本地根节点截住子命令参数；
//! - 服务端注册完整 `quest ...` 与 `questcore ...`，玩家输入 `/quest track xxx` 时客户端解析失败自动转发服务端。

use mod_api::{
    ClientCommandRegistration, ClientHost, Command, CommandArgumentValue, CommandInvocation,
    CommandRegistration, CommandSource, RegisterClientCommandsEvent, RegisterCommandsEvent,
    ServerHost, Text,
};

use crate::server;

fn arg_str(inv: &CommandInvocation, name: &str) -> Option<String> {
    match inv.argument(name) {
        Some(CommandArgumentValue::String(s)) => Some(s.clone()),
        _ => None,
    }
}

fn err_text(msg: impl Into<String>) -> Box<Text> {
    let m = msg.into();
    let full = if m.contains("[任务]") || m.contains("[QuestCore]") { m } else { format!("[任务] {m}") };
    Box::new(Text::literal(full))
}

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
            let id = arg_str(inv, "id").unwrap_or_default();
            server::cmd_track(host, player, Some(&id))
        }
        "untrack" => Ok(server::cmd_untrack(host, player)),
        "claim" => {
            let id = arg_str(inv, "id").unwrap_or_default();
            server::cmd_claim(host, player, &id)
        }
        "status" | "list" | "progress" => Ok(server::cmd_status(host, player)),
        "" | "help" => Ok(
            "§b[QuestCore] 用法：/quest 打开任务书 | /quest track <id> 追踪 | /quest untrack 取消追踪 | /quest claim <id> 领奖 | /quest status 查看进度"
                .to_string(),
        ),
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

pub fn register_server(event: &mut RegisterCommandsEvent<'_>) {
    // Command::new(usage: &str) 内部转 owned（见 command/types.rs）
    let roots: [&'static str; 2] = ["quest", "questcore"];
    for root in roots {
        let specs = [
            format!("{root}"),
            format!("{root} track <id:string>"),
            format!("{root} untrack"),
            format!("{root} claim <id:string>"),
            format!("{root} status"),
            format!("{root} help"),
        ];
        for spec in specs {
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