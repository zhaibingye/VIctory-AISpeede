//! Format ordinary launch-argument errors from clap's structured fields, not by
//! replacing English fragments (which might also occur in a supplied path).

use std::error::Error as _;

use clap::error::{ContextKind as Field, ErrorKind};

pub(super) fn exit_cli(err: clap::Error, command: Option<&str>) -> ! {
    if let Some(command @ ("play" | "run")) = command
        && let Some(reason) = launch_argument_error(&err)
    {
        eprintln!("启动参数有误：{reason}\n查看用法：victory {command} --help");
        std::process::exit(err.exit_code());
    }
    // In particular, --help / --version still use clap's normal stream and
    // successful exit code; developer commands retain their own diagnostics.
    err.exit()
}

fn launch_argument_error(err: &clap::Error) -> Option<String> {
    let field = |kind| err.get(kind).map(ToString::to_string);
    let arg = || field(Field::InvalidArg);
    Some(match err.kind() {
        ErrorKind::ArgumentConflict => {
            let arg = arg()?;
            let prior = field(Field::PriorArg)?;
            if prior == arg || prior.is_empty() {
                format!("不能重复指定 {arg}。")
            } else {
                format!("{arg} 和 {prior} 不能同时使用。")
            }
        }
        ErrorKind::MissingRequiredArgument => format!("缺少必需参数：{}。", arg()?),
        ErrorKind::UnknownArgument => {
            let mut msg = format!("无法识别参数“{}”。", arg()?);
            if let Some(suggestion) = field(Field::SuggestedArg) {
                msg.push_str(&format!("是否要使用 {suggestion}？"));
            }
            msg
        }
        ErrorKind::InvalidValue | ErrorKind::ValueValidation => {
            let value = field(Field::InvalidValue)?;
            let mut msg = if value.is_empty() {
                format!("请为 {} 指定一个值。", arg()?)
            } else {
                format!("{} 的值“{value}”无效。", arg()?)
            };
            if let Some(choices) = field(Field::ValidValue).filter(|s| !s.is_empty()) {
                msg.push_str(&format!("可选值：{choices}。"));
            } else if let Some(source) = err.source() {
                // Numeric parsers, for example, include the actual allowed range.
                msg.push_str(&format!("详细原因：{source}"));
            }
            msg
        }
        // Leave unrecognised errors intact rather than dropping their details.
        _ => return None,
    })
}
