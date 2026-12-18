# VI Radio — Apple Music Edition

[![Functional / Funcional](https://img.shields.io/badge/status-functional-brightgreen)](https://github.com/Emerydomic/VI-Radio-Apple-Music/releases/tag/apple-v0.3.2) [![Version](https://img.shields.io/badge/version-0.3.2-blue)](https://github.com/Emerydomic/VI-Radio-Apple-Music/releases/tag/apple-v0.3.2) [![MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE) [![VODKA](https://img.shields.io/badge/tested%20with-VODKA%200.7.0-lightgrey)](https://github.com/Emerydomic/VI-Radio-Apple-Music/releases/tag/apple-v0.3.2)

**[Download v0.3.2 / Descargar v0.3.2](https://github.com/Emerydomic/VI-Radio-Apple-Music/releases/download/apple-v0.3.2/VI-Radio-Apple-Music-v0.3.2.zip)** · [Release notes / Notas de versión](https://github.com/Emerydomic/VI-Radio-Apple-Music/releases/tag/apple-v0.3.2) · [Changelog](CHANGELOG.md) · [Roadmap / Hoja de ruta](ROADMAP.md)

> Download the release ZIP, not GitHub's automatically generated source archive. / Descarga el ZIP de la release, no el archivo de código fuente generado automáticamente por GitHub.

SHA-256: `68f787ed6efd8170188b737be5ee9c4d64b770781568b992b3428d020e3b5c13`. See [checksums / sumas de verificación](SHA256SUMS.txt).

**Author / project owner:** [@Emerydomic](https://github.com/Emerydomic)  
**Language / Idioma:** English and Español  
**Status / Estado:** Functional — tested in-game by the project owner / Funcional — probado dentro del juego por el propietario del proyecto.  
**Current release / Versión actual:** [v0.3.2](https://github.com/Emerydomic/VI-Radio-Apple-Music/releases/tag/apple-v0.3.2). Emerydomic confirmed audio and the station icon during two hours of gameplay with no reported issues. / Emerydomic confirmó el audio y el icono de la emisora durante dos horas de juego sin incidencias.

> **AI disclosure:** AI tools assisted with code adaptation, debugging, testing, and documentation. Emerydomic directed the project and tested the mod. See [AI and credits](CREDITS.md).

## English

This project adapts the open-source GTA VI radio mod by c4k3ss to use Apple Music for Windows while retaining the original radio engine. Apple Music session controls and process audio capture use Windows APIs. The project does not bypass DRM.

### Install

1. Close GTA VI and VODKA.
2. Back up your existing `VODKA/mods` folder.
3. Extract the [release ZIP](https://github.com/Emerydomic/VI-Radio-Apple-Music/releases/download/apple-v0.3.2/VI-Radio-Apple-Music-v0.3.2.zip) and copy the four files from the folder inside it into `VODKA/mods`:
   - `apple_radio.asi`
   - `apple_radio.toml`
   - `apple_icon_rgba.bin`
   - `AppleControls.exe`
4. Keep Spotify VI Radio and this edition from loading together. Remove or move the old `vi_radio.asi` from any folder VODKA scans, including paths added through `LARP_MODS_DIR`.
5. Start Apple Music, play a track, then launch GTA VI through VODKA.

### Basic controls

With the radio wheel open, hold **D-pad Left**. **Circle** skips forward, **Square** goes back, **Triangle** toggles play/pause, **R1** requests shuffle, and **D-pad Up/Down** changes station volume. Keyboard hotkeys are off by default.

Press **F5** while the game window is focused to open the control panel. VODKA also uses F5 for its on-foot toggle, so launch `AppleControls.exe` directly before playing or change the menu key in the panel. The panel can remap the keyboard shortcuts and six controller actions. It also offers a visual badge over the selected station while holding D-pad Left or Q.

### Settings

Edit `apple_radio.toml` with the game closed. `continuous_radio = true` is the default. `station_volume` ranges from 0 to 2. Controller mappings and menu-key choices are saved in `apple_controls.json` beside the mod.

### Known limitations

Apple Music exposes session metadata and controls on tested Windows 10. Captured audio was observed from `AMPLibraryAgent.exe` on the tested track. The in-game radio image and overlay may vary with VODKA, window mode, DPI, and graphics settings. The project has not been certified across other game or VODKA versions. The original installation should be backed up before use.

## Español

Este proyecto adapta el mod de radio de GTA VI de c4k3ss para usar Apple Music en Windows y conserva el motor original. Los controles multimedia y la captura de audio utilizan APIs de Windows. El proyecto no elude DRM.

### Instalación

1. Cierra GTA VI y VODKA.
2. Haz una copia de seguridad de `VODKA/mods`.
3. Extrae el [ZIP de la release](https://github.com/Emerydomic/VI-Radio-Apple-Music/releases/download/apple-v0.3.2/VI-Radio-Apple-Music-v0.3.2.zip) y copia los cuatro archivos de la carpeta interior en `VODKA/mods`:
   - `apple_radio.asi`
   - `apple_radio.toml`
   - `apple_icon_rgba.bin`
   - `AppleControls.exe`
4. Evita cargar a la vez VI Radio original y esta edición. Mueve o retira `vi_radio.asi` de cualquier carpeta que VODKA cargue, incluidas rutas añadidas mediante `LARP_MODS_DIR`.
5. Abre Apple Music, reproduce una canción y luego inicia GTA VI con VODKA.

### Controles básicos

Con la rueda de radio abierta, mantén **izquierda en la cruceta**. **Círculo** avanza, **Cuadrado** retrocede, **Triángulo** reproduce o pausa, **R1** solicita el modo aleatorio y **arriba/abajo en la cruceta** ajusta el volumen de la emisora. Los atajos de teclado están desactivados inicialmente.

Pulsa **F5** con la ventana del juego enfocada para abrir el panel de controles. VODKA también usa F5 para el modo a pie, así que puedes abrir `AppleControls.exe` antes de jugar o cambiar la tecla desde el panel. Permite reasignar los atajos del teclado y seis acciones del mando. También muestra un indicador visual sobre la emisora seleccionada al mantener izquierda en la cruceta o Q.

### Configuración

Edita `apple_radio.toml` con el juego cerrado. El modo predeterminado es `continuous_radio = true`. `station_volume` admite valores de 0 a 2. Las asignaciones del mando y la tecla del menú se guardan en `apple_controls.json`, junto al mod.

### Limitaciones conocidas

En las pruebas de Windows 10, Apple Music expuso metadatos y controles de sesión. La señal capturada se observó en `AMPLibraryAgent.exe` con una canción probada. La imagen en la rueda y el indicador pueden variar según VODKA, el modo de ventana, la escala de pantalla y los ajustes gráficos. No se certificó en otras versiones del juego o de VODKA. Haz una copia de seguridad antes de instalar.

## Compatibility / Compatibilidad

| Component / Componente | Evidence / Evidencia |
| --- | --- |
| Windows 10, VODKA 0.7.0, GTA VI Xbox build 1.0.2.1 | Playback and controls tested by maintainer / Reproducción y controles probados por el responsable |
| Other versions / Otras versiones | Not yet verified / Sin verificar |
| v0.3.2 | Stable release / Versión estable |

The radio icon and overlay may vary by configuration. No broad compatibility or performance guarantee is implied. / El icono y el indicador pueden variar según la configuración. No se garantiza compatibilidad universal ni rendimiento.

## Community / Comunidad

- [Report a bug / Reportar un error](https://github.com/Emerydomic/VI-Radio-Apple-Music/issues/new?template=bug_report.yml)
- [Request a feature / Sugerir una mejora](https://github.com/Emerydomic/VI-Radio-Apple-Music/issues/new?template=feature_request.yml)
- [Contributing / Contribuir](CONTRIBUTING.md)
- [Security / Seguridad](SECURITY.md)

## Build / Compilación

See [`docs/BUILD.md`](docs/BUILD.md) for the Rust 1.100.1 x64 MSVC build steps. Consulta ese documento para compilar el proyecto con Rust 1.100.1, x64 y MSVC.

## Credits and license / Créditos y licencia

See [`CREDITS.md`](CREDITS.md) and [`LICENSE`](LICENSE). Consulta [`CREDITS.md`](CREDITS.md) y [`LICENSE`](LICENSE).
