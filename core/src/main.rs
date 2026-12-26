use qingzhou_core::start;

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.windows(2)
        .find(|w| w[0] == name)
        .map(|w| w[1].clone())
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let data_dir = arg_value(&args, "--data-dir").unwrap_or_else(|| {
        std::env::current_dir()
            .map(|p| p.join("qz-data").to_string_lossy().to_string())
            .unwrap_or_else(|_| "./qz-data".to_string())
    });
    let port: u16 = arg_value(&args, "--port")
        .and_then(|p| p.parse().ok())
        .unwrap_or(0);
    // --print-token is used by the Android shell to read port/token from stdout.
    let print_token = args.iter().any(|a| a == "--print-token");
    // --announce <path> writes port/token to a file instead (for callers that cannot pipe).
    let announce = arg_value(&args, "--announce");

    match start(&data_dir, port).await {
        Ok(s) => {
            if let Some(path) = &announce {
                let body = format!("QZ_PORT={}\nQZ_TOKEN={}\n", s.port, s.token);
                let _ = std::fs::write(path, body);
            }
            if print_token {
                println!("QZ_PORT={}", s.port);
                println!("QZ_TOKEN={}", s.token);
            } else {
                println!("轻舟 Qingzhou 已启动（仅本机回环）");
                println!("数据目录: {}", data_dir);
                println!("打开: {}", s.url);
                println!("按 Ctrl+C 结束");
            }
            let _ = tokio::signal::ctrl_c().await;
            println!("已退出");
        }
        Err(e) => {
            eprintln!("启动失败: {}", e);
            std::process::exit(1);
        }
    }
}
