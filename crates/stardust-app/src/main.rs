fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    match (args.next().as_deref(), args.next()) {
        (Some("--session"), Some(repo)) => {
            stardust_app::run_session(repo.into(), args.next(), |_, _| {})
        }
        _ => stardust_app::run(),
    }
}
