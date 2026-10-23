use std::path::Path;
use std::process::ExitCode;

use coordinator_server::openapi_documents;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (check, dir) = match args.as_slice() {
        [flag, dir] if flag == "--check" => (true, dir.clone()),
        [flag] if flag == "--check" => (true, "docs/openapi".to_owned()),
        [dir] => (false, dir.clone()),
        [] => (false, "docs/openapi".to_owned()),
        _ => {
            eprintln!("usage: gen-openapi [--check] [DIR]");
            return ExitCode::from(2);
        }
    };
    let mut stale = Vec::new();
    for (name, json) in openapi_documents() {
        let path = Path::new(&dir).join(name);
        if check {
            if std::fs::read_to_string(&path).ok().as_deref() != Some(json.as_str()) {
                stale.push(path.display().to_string());
            }
        } else if let Err(e) = std::fs::write(&path, json) {
            eprintln!("cannot write {}: {e}", path.display());
            return ExitCode::FAILURE;
        }
    }
    if stale.is_empty() {
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "stale OpenAPI documents (run gen-openapi): {}",
            stale.join(", ")
        );
        ExitCode::FAILURE
    }
}
