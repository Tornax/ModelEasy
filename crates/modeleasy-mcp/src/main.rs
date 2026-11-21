//! Servidor MCP de ModelEasy por stdio.
//!
//! Uso: `modeleasy-mcp [--root <carpeta>]`. Las rutas relativas que reciban las
//! herramientas se resuelven contra esa carpeta (por defecto, la actual).

mod server;

use std::path::PathBuf;

use rmcp::ServiceExt;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut root = std::env::current_dir()?;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--root" => root = PathBuf::from(args.next().ok_or("falta el valor de --root")?),
            "-h" | "--help" => {
                eprintln!("Uso: modeleasy-mcp [--root <carpeta>]");
                return Ok(());
            }
            other => return Err(format!("argumento desconocido: {other}").into()),
        }
    }
    // stdout queda reservado al protocolo; los mensajes van a stderr.
    eprintln!("modeleasy-mcp escuchando por stdio en {}", root.display());
    let service = server::ModelEasyServer::new(root)
        .serve(rmcp::transport::stdio())
        .await?;
    service.waiting().await?;
    Ok(())
}
