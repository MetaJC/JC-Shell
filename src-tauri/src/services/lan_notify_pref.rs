// Copyright 2024-2026 OpenJC (https://www.openjc.cc)
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0

//! 桌面消息系统通知开关的跨进程共享配置。
//! 存放于共享目录 `notify-prefs.txt`：GUI 与 `jc-lan-service --notifier` 用户会话通知器
//! 读写同一份纯文本（两行：首行固定为 1 表示始终允许通知，第二行为 1/0 表示
//! 「在软件运行时开启通知」）。Windows 无需像 Android 那样单独授权通知，
//! 因此不再提供「允许通知」总开关，首行仅为兼容旧文件格式保留。
use crate::common::{paths, AppResult};
use std::path::PathBuf;

/// 默认关闭「在软件运行时开启通知」：即默认仅在主程序未运行时弹系统通知，
/// 避免软件切到后台/托盘时被持续弹窗打扰；用户可按需打开。
const DEFAULT_WHEN_RUNNING: bool = false;

fn pref_file() -> PathBuf {
    paths::lan_shared_dir().join("notify-prefs.txt")
}

fn parse_flag(raw: Option<&str>, fallback: bool) -> bool {
    match raw.map(str::trim) {
        Some("1") | Some("true") => true,
        Some("0") | Some("false") => false,
        _ => fallback,
    }
}

/// 读取「在软件运行时开启通知」开关（兼容两行旧格式：取第二行）。
pub fn get_in_running() -> bool {
    let text = std::fs::read_to_string(pref_file()).unwrap_or_default();
    let mut lines = text.lines();
    let _legacy_allow = lines.next();
    parse_flag(lines.next(), DEFAULT_WHEN_RUNNING)
}

pub fn set_in_running(enabled: bool) -> AppResult<()> {
    let path = pref_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // 首行固定写 1：通知始终允许，不再由设置页控制。
    let body = format!("1\n{}\n", if enabled { 1 } else { 0 });
    std::fs::write(path, body)?;
    Ok(())
}