use std::net::SocketAddr;
use std::path::Path;
use std::process::exit;
use std::sync::Arc;
use tokio::net::TcpListener;
use warp::Filter;
use mockiapi::access_log::access_log;
use mockiapi::config::{self, Command, Environment, USAGE};
use mockiapi::middlewares::grpc_registry::GrpcRegistry;
use mockiapi::mocks;
use mockiapi::persistence;
use mockiapi::models::Endpoints;
use mockiapi::request_log::RequestLog;
use mockiapi::routes::{admin_routes, dashboard_routes, log_routes, mock_routes, websocket_routes};

#[tokio::main]
async fn main() {
    let (port, mocks_file, data_dir, persist, body_limit, request_log, allowed_hosts) = match config::parse(std::env::args().skip(1), Environment::read()) {
        Ok(Command::Serve { port, mocks, data_dir, persist, body_limit, request_log, allowed_hosts }) => {
            (port, mocks, data_dir, persist, body_limit, request_log, allowed_hosts)
        }
        Ok(Command::Help) => {
            println!("{USAGE}");
            return;
        }
        Err(error) => {
            eprintln!("error: {error}\n\n{USAGE}");
            exit(2);
        }
    };

    env_logger::init();

    create_data_dir(&data_dir).await;

    let endpoints = if persist { Endpoints::kept_in(&data_dir) } else { Endpoints::in_memory(&data_dir) };
    let registry = Arc::new(GrpcRegistry::new());

    // Before the port is opened, so the first request already finds the endpoints.
    restore_endpoints(&endpoints, &registry).await;

    // After the saved endpoints, so the file wins where both answer a method of a path.
    if let Some(file) = mocks_file {
        load_mocks(&file, &endpoints, &registry).await;
        endpoints.save().await;
    }

    let log = RequestLog::new(request_log);
    // Any website may call the mocks, and only them: the app under test has its own origin.
    // The WebSocket routes come first because the mocks answer everything, and an upgrade has
    // to be seen before that.
    let mocked = websocket_routes(endpoints.clone(), log.clone())
        .or(mock_routes(endpoints.clone(), Arc::clone(&registry), body_limit, log.clone()))
        .with(warp::cors().allow_any_origin());
    let routes = admin_routes(endpoints, registry, allowed_hosts.clone())
        .or(log_routes(log, allowed_hosts))
        .or(dashboard_routes())
        .or(mocked)
        .with(access_log());

    let address = SocketAddr::from(([0, 0, 0, 0], port));
    // Binding first means the line below is only printed once the port is really taken.
    let listener = match TcpListener::bind(address).await {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("error: could not listen on port {port}: {error}");
            eprintln!("Is another server using it? Choose another port with --port <PORT>.");
            exit(1);
        }
    };

    println!(".: Server running at http://localhost:{port}");
    warp::serve(routes).incoming(listener).run().await;
}

/// Creates the directory the endpoints and their responses are kept in, which is not part
/// of the release binary or the Docker image. Stops the process when it cannot be created:
/// no endpoint could be registered without it.
async fn create_data_dir(data_dir: &Path) {
    if let Err(error) = tokio::fs::create_dir_all(data_dir).await {
        eprintln!("error: could not create the data directory {}: {error}", data_dir.display());
        eprintln!("Choose another one with --data-dir <DIR>.");
        exit(1);
    }
}

/// Registers the endpoints an earlier run saved, or stops the process when their file cannot
/// be read: starting empty would write over it at the next change.
async fn restore_endpoints(endpoints: &Endpoints, registry: &GrpcRegistry) {
    let saved_file = endpoints.saved_file()
        .map(|file| file.path().to_path_buf())
        .unwrap_or_default();
    let saved_file = saved_file.display();

    match persistence::restore(endpoints, registry).await {
        Ok(restored) => {
            for skipped in &restored.skipped {
                eprintln!("warning: skipped a saved endpoint: {skipped}");
            }

            if restored.loaded > 0 {
                println!(".: Restored {} endpoints from {saved_file}", restored.loaded);
            }
        }
        Err(error) => {
            eprintln!("error: could not restore the endpoints saved in {saved_file}: {error}");
            eprintln!("Fix or remove the file, or start without it with --no-persist.");
            exit(1);
        }
    }
}

/// Registers the endpoints of the mocks file, or stops the process when it cannot be loaded:
/// a server that starts without the mocks it was asked for would fail later and less clearly.
async fn load_mocks(file: &Path, endpoints: &Endpoints, registry: &GrpcRegistry) {
    match mocks::load_file(file, endpoints, registry).await {
        Ok(loaded) => {
            // Printed, not logged: without RUST_LOG the logger only shows errors.
            for warning in &loaded.warnings {
                eprintln!("warning: {warning}");
            }

            println!(".: Loaded {} endpoints from {}", loaded.registered, file.display());
        }
        Err(error) => {
            eprintln!("error: could not load {}: {error}", file.display());
            exit(1);
        }
    }
}
