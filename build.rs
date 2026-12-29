fn main() {
    let now = time::OffsetDateTime::now_utc();
    println!(
        "cargo:rustc-env=SEARCH_MCP_BUILD_DATE={:04}.{:02}.{:02}.{:02}.{:02}",
        now.year(),
        now.month() as u8,
        now.day(),
        now.hour(),
        now.minute()
    );
}
