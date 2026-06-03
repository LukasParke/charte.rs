fn main() {
    if let Err(error) = charte_rs::cli::run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
