//! Binary shim: all logic lives in the library so benches and tests can
//! drive components directly; clap parses argv and `run` dispatches. The
//! argv may arrive in the jq or yq grammar, which the compat shell
//! translates before clap sees it (see `pyrs_yaml_cli::compat`).

fn main() {
    // Windows reserves 1 MiB for the main thread by default (PE /STACK), while
    // Linux gives it 8 MiB. Debug builds of clap's command tree exceed 1 MiB
    // and abort with STATUS_STACK_OVERFLOW before argv is even parsed. Running
    // the entry point on a thread with the Linux-sized stack keeps both hosts
    // on the same footing without changing the library's behaviour.
    let handle = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(pyrs_yaml_cli::main_from_env)
        .expect("failed to start pyq");
    if handle.join().is_err() {
        std::process::exit(101);
    }
}
