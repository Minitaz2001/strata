# Dot-source this file on Windows PowerShell before running cargo:
#   . .\env.ps1
$localRust = Join-Path (Split-Path $PSScriptRoot -Parent) "bimkernel\strata\l0"
if (Test-Path (Join-Path $localRust ".cargo\bin\cargo.exe")) {
    $env:RUSTUP_HOME = Join-Path $localRust ".rustup"
    $env:CARGO_HOME  = Join-Path $localRust ".cargo"
    $env:Path = "$env:CARGO_HOME\bin;" + $env:Path
}
