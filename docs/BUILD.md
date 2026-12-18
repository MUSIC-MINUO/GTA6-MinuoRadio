# Build / Compilación

## English

Requirements: Rust 1.100.1 (`x86_64-pc-windows-msvc`), Visual Studio 2022 C++ Build Tools, and a Windows SDK. From `asi/` run:

```powershell
cargo test --locked --release
cargo build --locked --release
Copy-Item target/release/vi_radio.dll ../dist/minuo_radio.asi
```

Build the Windows control panel from the repository root with Windows PowerShell and .NET Framework 4:

```powershell
./tools/build-controls.ps1
```

## Español

Requisitos: Rust 1.100.1 (`x86_64-pc-windows-msvc`), herramientas C++ de Visual Studio 2022 y Windows SDK. Desde `asi/`, ejecuta los comandos anteriores. Para compilar el panel, ejecuta `./tools/build-controls.ps1` desde la raíz con Windows PowerShell y .NET Framework 4.
