//! Runs the real core disk tasks against loop devices on image files. Only ever inside a throwaway privileged
//! Linux container (see `run.sh`): it refuses to start anywhere else, and touches only the loop devices it made.

#[cfg(unix)]
mod harness;
#[cfg(unix)]
mod scenarios;

#[cfg(unix)]
fn main() {
    if std::env::consts::OS != "linux" {
        println!("itest: linux only");
        return;
    }
    if std::env::var("CRYPTIC_VAULTS_ITEST").as_deref() != Ok("1") {
        eprintln!("itest: refusing to run: set CRYPTIC_VAULTS_ITEST=1 (throwaway container only)");
        std::process::exit(2);
    }
    if !rustix::process::geteuid().is_root() {
        eprintln!("itest: refusing to run: must be root");
        std::process::exit(2);
    }
    let failures = scenarios::run_all();
    if failures > 0 {
        println!("itest: {failures} FAIL");
        std::process::exit(1);
    }
    println!("itest: all PASS");
}

#[cfg(not(unix))]
fn main() {
    println!("itest: linux only");
}
