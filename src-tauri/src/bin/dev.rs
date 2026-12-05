//! Headless dev harness: `cargo run --bin dev -- <command>`.
//! Commands: login | whoami | logout

use redlauncher_lib::auth;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cmd = std::env::args().nth(1).unwrap_or_default();
    let client = auth::http_client()?;
    match cmd.as_str() {
        "login" => {
            let id = auth::client_id()?;
            // Silent first; fall back to the device-code flow.
            match auth::silent_login(&client, &id).await {
                Ok(s) => println!("signed in silently as {} ({})", s.name, s.uuid),
                Err(auth::AuthError::SignInRequired) => {
                    let code = auth::start_device_code(&client, &id).await?;
                    println!(
                        "Open {} and enter the code: {}",
                        code.verification_uri, code.user_code
                    );
                    let s = auth::finish_device_login(&client, &id, &code).await?;
                    println!("signed in as {} ({})", s.name, s.uuid);
                }
                Err(e) => return Err(e.into()),
            }
        }
        "whoami" => {
            let s = auth::silent_login(&client, &auth::client_id()?).await?;
            println!("{} ({})", s.name, s.uuid);
        }
        "logout" => {
            auth::sign_out()?;
            println!("signed out");
        }
        _ => eprintln!("usage: dev <login|whoami|logout>"),
    }
    Ok(())
}
