# Optional helper on Windows PowerShell when using a custom Rust toolchain root:
#   $env:STRATA_RUST_ROOT = "C:\path\to\rust-root"
#   . .\env.ps1
# If STRATA_RUST_ROOT is unset, the standard system `cargo` on PATH is used.
if ($env:STRATA_RUST_ROOT -and (Test-Path (Join-Path $env:STRATA_RUST_ROOT ".cargo\bin\cargo.exe"))) {
    $env:RUSTUP_HOME = Join-Path $env:STRATA_RUST_ROOT ".rustup"
    $env:CARGO_HOME  = Join-Path $env:STRATA_RUST_ROOT ".cargo"
    $env:Path = "$env:CARGO_HOME\bin;" + $env:Path
}
