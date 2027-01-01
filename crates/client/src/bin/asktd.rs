//! 옆에 깔린 `askt`의 본체를 부름. 사람이 프로세스 목록과 서비스 설정에서 알아보게 이름을 따로 둠

use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let askt = match std::env::current_exe() {
        Ok(me) => me.with_file_name("askt"),
        Err(e) => {
            eprintln!("asktd: 깔린 곳을 모름: {e}");
            return ExitCode::from(2);
        }
    };
    // 바꿔 띄우므로 잘됐으면 돌아오지 않음
    let failed = Command::new(&askt)
        .arg0("asktd")
        .arg("daemon")
        .args(std::env::args_os().skip(1))
        .exec();
    eprintln!("asktd: {}를 띄우지 못함: {failed}", askt.display());
    ExitCode::from(2)
}
