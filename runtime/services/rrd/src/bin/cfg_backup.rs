// SPDX-License-Identifier: Apache-2.0
//! cfg_backup —— 装配单与轴标定备份/恢复薄壳（S40-4），策略在 `rrd::cfg_bak`。

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("用法: cfg_backup <backup|restore> --profile <装配单.toml> --axis-dir <轴档案目录> --bundle <备份目录>");
        return std::process::ExitCode::SUCCESS;
    }
    let res = rrd::cfg_bak::rr3_bak_parse(&args).and_then(|a| match a.mode {
        rrd::cfg_bak::Rr3BakMode::Backup => rrd::cfg_bak::rr3_bak_backup(&a),
        rrd::cfg_bak::Rr3BakMode::Restore => rrd::cfg_bak::rr3_bak_restore(&a),
    });
    match res {
        Ok(v) => {
            println!("{v}");
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("cfg_backup: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}
