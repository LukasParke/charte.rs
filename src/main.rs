fn main() {
    if let Err(error) = cheart::cli::run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
