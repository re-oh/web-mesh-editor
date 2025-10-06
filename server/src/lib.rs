use notify::{RecursiveMode, Watcher};
use rouille::{Response, Server};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    thread,
};

type AssetMap = HashMap<String, Vec<u8>>;

struct Config {
    web_dir: PathBuf,
}

impl Config {
    fn new() -> Self {
        let current_dir = std::env::current_dir().unwrap();
        Self {
            web_dir: current_dir.join("web"),
        }
    }
}

fn collect_files_recursively(dir: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    if dir.is_dir() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                collect_files_recursively(&path, files)?;
            } else {
                files.push(path);
            }
        }
    }
    Ok(())
}

fn path_to_url_key(path: &Path, web_dir: &Path) -> Option<String> {
    path.strip_prefix(web_dir)
        .ok()
        .and_then(|p| p.to_str())
        .map(|s| format!("/{}", s.replace('\\', "/")))
}

fn load_assets(config: &Config) -> AssetMap {
    let mut all_file_paths = Vec::new();
    if let Err(e) = collect_files_recursively(&config.web_dir, &mut all_file_paths) {
        eprintln!("Error collecting files from {:?}: {}", config.web_dir, e);
    }

    let mut assets = HashMap::new();
    for path in &all_file_paths {
        if let Some(url_key) = path_to_url_key(path, &config.web_dir) {
            match fs::read(path) {
                Ok(content) => {
                    assets.insert(url_key.clone(), content);
                    println!("Loaded: {}", url_key);
                }
                Err(e) => eprintln!("Failed to read {:?}: {}", path, e),
            }
        }
    }

    println!("Preloaded {} assets into memory.", assets.len());
    assets
}

fn setup_file_watcher(assets: Arc<RwLock<AssetMap>>, config: &Config) {
    let web_dir = config.web_dir.clone();
    let web_dir_for_handler = config.web_dir.clone();

    thread::spawn(move || {
        let mut watcher = notify::recommended_watcher(move |res| {
            handle_file_event(res, &assets, &web_dir_for_handler);
        })
        .unwrap();

        if let Err(e) = watcher.watch(web_dir.as_path(), RecursiveMode::Recursive) {
            eprintln!("Failed to watch {:?}: {}", web_dir, e);
        }

        println!("File watcher started.");
        loop {
            thread::sleep(std::time::Duration::from_secs(60));
        }
    });
}

fn handle_file_event(
    res: Result<notify::Event, notify::Error>,
    assets: &Arc<RwLock<AssetMap>>,
    web_dir: &Path,
) {
    let event = match res {
        Ok(e) => e,
        Err(_) => return,
    };

    let mut assets_guard = assets.write().unwrap();

    for path in event.paths {
        let url_key = match path_to_url_key(&path, web_dir) {
            Some(key) => key,
            None => continue,
        };

        match event.kind {
            notify::EventKind::Modify(_) | notify::EventKind::Create(_) => {
                println!("Reloading: {}", url_key);
                match fs::read(&path) {
                    Ok(content) => {
                        assets_guard.insert(url_key, content);
                    }
                    Err(e) => eprintln!("Failed to reload {:?}: {}", path, e),
                }
            }
            notify::EventKind::Remove(_) => {
                println!("Removing: {}", url_key);
                assets_guard.remove(&url_key);
            }
            _ => {}
        }
    }
}

fn get_mime_type(path: &str) -> &'static str {
    let extension = Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("");

    println!("Matching mime for path: {}", path);

    let mime = match extension {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" => "application/javascript; charset=utf-8",
        "wasm" => "application/wasm",
        "json" => "application/json; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "svg" => "image/svg+xml",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    };

    println!("path: {}\nmime: {}", path, mime);

    mime
}

fn handle_request(request: &rouille::Request, assets: &AssetMap) -> Response {
    let url = request.url();
    println!("Request: {} {}", request.method(), url);

    if url == "/" {
        return match assets.get("/index.html") {
            Some(content) => Response::from_data("text/html; charset=utf-8", content.clone()),
            None => Response::text("index.html not found").with_status_code(500),
        };
    }

    match assets.get(&url) {
        Some(content) => Response::from_data(get_mime_type(&url), content.clone()),
        None => match assets.get("/index.html") {
            Some(content) => Response::from_data("text/html; charset=utf-8", content.clone()),
            None => Response::text("Not found").with_status_code(404),
        },
    }
}

pub fn init() {
    let config = Config::new();
    let assets = Arc::new(RwLock::new(load_assets(&config)));

    setup_file_watcher(Arc::clone(&assets), &config);

    let server_assets = Arc::clone(&assets);
    let server = Server::new("localhost:3000", move |request| {
        let assets_guard = server_assets.read().unwrap();
        handle_request(request, &assets_guard)
    })
    .unwrap();

    println!("Server build: 003");
    println!("Server running on http://localhost:3000");
    server.run();
}
