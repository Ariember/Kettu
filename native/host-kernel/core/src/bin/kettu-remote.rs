fn main() -> std::process::ExitCode {
    match kettu_host_core::desktop::ssh::daemon::run(std::env::args().skip(1).collect()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(code) => {
            eprintln!("kettu-remote: {code}");
            std::process::ExitCode::from(if code == "daemon_not_running" { 3 } else { 1 })
        }
    }
}
