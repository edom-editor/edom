//! `edom-shell`: the edom window with the core alone, its one package remote-control. An app
//! with packages is a distribution, whose `main` is `edom_dist::main!` (decision 0182).

fn main() -> std::process::ExitCode {
    edom_shell::run(edom_dist::core_packages())
}
