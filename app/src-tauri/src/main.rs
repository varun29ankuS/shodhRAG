// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Started as the OCR child (see shodh_rag::processing::ocr::worker): read
    // scans for the app over stdin/stdout, without the app's window or state.
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(
            shodh_rag::processing::ocr::worker::WORKER_ARG,
        ))
    {
        shodh_rag::processing::ocr::worker::serve_stdio();
    }
    // Started by another AI app to search the shared library (see library_share.rs): MCP
    // over stdin/stdout, passed on to the running app. Before the single-instance check,
    // so it neither starts Shodh nor wakes the running one.
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(shodh_rag::library_mcp::BRIDGE_ARG))
    {
        shodh_rag_app_lib::run_library_bridge();
    }
    // Started as the guard of the built-in model's server, which ends with Shodh
    // (see shodh_rag::local_models::process). Windows needs none: a job does it.
    #[cfg(unix)]
    if shodh_rag::local_models::process::is_guard_arg(std::env::args_os().nth(1).as_deref()) {
        shodh_rag::local_models::process::guard_main();
    }
    shodh_rag_app_lib::run()
}
