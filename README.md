# CoupCat

**Un editor de video libre y de código abierto hecho en Rust** — edición al estilo
CapCut, muchos filtros y sin muros de pago. CoupCat sigue la filosofía *"nativo, no
envuelto"* de Artcraft: una aplicación de escritorio real, no un navegador dentro de
una caja. Una versión Web App (para Android y otros teléfonos) es un objetivo
planeado desde el mismo código.

> **Estado:** en desarrollo activo. El motor de edición compila y funciona; la
> interfaz de escritorio ya tiene importación, línea de tiempo, previsualización,
> filtros, texto, transiciones, audio, recorte de fondo y subtítulos. Mira la hoja
> de ruta más abajo.

## Cómo contribuir

Las contribuciones se coordinan con **issues** y **pull requests**: buscas (o creas)
un issue, **comentas para tomarlo**, trabajas en tu rama y abres un PR. El proceso
completo, pensado para que lo siga tanto una persona como un modelo de IA, está en
**[CONTRIBUTING.md](CONTRIBUTING.md)**.

## De dónde viene el código

CoupCat no parte de cero. Es un **trabajo derivado**: reutiliza el **motor de video
en Rust** de
[`artcraft-android/capcraft-android`](https://github.com/artcraft-android/capcraft-android)
(a su vez construido sobre el motor *Concat* de jub0t y colaboradores) — un motor de
video completo e independiente de plataforma, dividido en crates `concat-*`.
Conservamos ese motor y **reemplazamos la interfaz Android/Kotlin por una interfaz de
escritorio/web nueva en [Dioxus](https://dioxuslabs.com/)**.

CoupCat es un proyecto independiente, con su propio historial de Git. No está afiliado
ni respaldado por ArtCraft, el proyecto Concat, ByteDance ni CapCut.

**Licencia:** AGPL-3.0-or-later, heredada del motor original. CoupCat se mantiene
libre y de código abierto, conserva el copyright y la licencia de los autores
originales (como exige la AGPL) y publica sus propios aportes bajo la misma licencia.
Consulta `LICENSE`, `NOTICE` y `THIRD_PARTY_NOTICES.md`.

## El motor (`src/crates/`)

| Crate | Rol |
|-------|-----|
| `concat-core` | Tiempo, fotogramas y el modelo de línea de tiempo que comparte todo |
| `concat-project` | Datos del proyecto y de la línea de tiempo multipista |
| `concat-media` | Decodificar/codificar con **FFmpeg** (el único crate que sabe que FFmpeg existe) |
| `concat-render` | Convertir una línea de tiempo + marca de tiempo en un fotograma (**wgpu**) |
| `concat-effects` | Filtros y efectos, dibujados por shaders |
| `concat-text` | Títulos y texto |
| `concat-export` | Codificar la salida final y mezclar el audio |
| `concat-vision` | Modelos de recorte / eliminación de fondo *(IA en el dispositivo)* |
| `coupcat-desktop` | La aplicación de escritorio en Dioxus (interfaz, audio, subtítulos) |

Los crates `concat-host` y `concat-speech` del repositorio original se conservan como
referencia pero están **excluidos del build**: CoupCat hace esas tareas por su cuenta
(recorte de fondo con `concat-vision` directamente; subtítulos con `whisper-rs`).

### La interfaz (`src/crates/coupcat-desktop/src/`)

La ventana se reparte por regiones, cada una en su archivo, para que varias personas puedan
trabajar a la vez sin pisarse:

| Archivo | Qué contiene |
|---------|--------------|
| `main.rs` | Solo arranca la ventana (icono, tamaño, ONNX Runtime) |
| `app.rs` | El componente raíz: crea el estado, lanza las tareas en segundo plano y compone las regiones |
| `ui/ctx.rs` | `Ctx`: el estado compartido que leen y escriben las regiones |
| `ui/topbar.rs` | Barra superior: menú del proyecto, indicador de guardado, nombre del proyecto, atajos y exportar |
| `ui/banners.rs` | Avisos bajo la barra y diálogos: recuperación, mensajes de archivo, cambios sin guardar, atajos, errores, progreso |
| `ui/resources.rs` | Panel de recursos (izquierda): pestañas Importar, Audio, Texto, Efectos, Transiciones y Subtítulos, con categorías, buscador y tarjetas |
| `ui/stage.rs` | Reproductor: vista previa, proporción del lienzo, tiempo, reproducir, bucle, pantalla completa y barra de búsqueda |
| `ui/settings.rs` | Ajustes del proyecto: proporción, resolución, tamaño personalizado y fotogramas por segundo |
| `ui/export_dialog.rs` | Diálogo de exportación: resolución, fotogramas, calidad y tamaño aproximado |
| `ui/agent.rs` | Modo agente (MCP): interruptor, carpeta permitida y datos de conexión |
| `ui/highlights.rs` | Panel «Momentos»: buscar lo más intenso de un clip largo y dejar solo eso |
| `ui/inspector/mod.rs` | Panel derecho: el inspector con pestañas según el tipo de clip (vídeo: Vídeo · Audio · Velocidad · Animación · Ajustes; imagen: Vídeo · Animación · Ajustes; audio: Audio · Velocidad; título: Texto · Animación) |
| `ui/inspector/props.rs` | Pestañas de transformar, velocidad, animación (entrada/salida/combinada con fotogramas clave) y ajustes de color (`concat.adjust`) |
| `ui/inspector/curve.rs` | Curvas de velocidad: preajustes y gráfica con puntos que se arrastran (de 0,1× a 10×) |
| `ui/toolbar.rs` | Barra de herramientas de la línea de tiempo: deshacer, rehacer, dividir, eliminar, texto, imán y zoom |
| `ui/timeline.rs` | Línea de tiempo: regla con marcas adaptativas, zoom (Ctrl + rueda), imán al arrastrar/recortar, cabeceras de pista, pistas, clips, cuadro fantasma al arrastrar y barra de estado |
| `ui/recorder.rs` | Grabador de pantalla: diálogo (pantalla, micrófono, audio del sistema, fps, cursor, carpeta), barra de grabación e importación a la librería |
| `ui/shortcuts.rs` | Teclas de edición (dividir, eliminar, duplicar, copiar y pegar, mover el cabezal) y la lista de atajos de la ayuda |
| `ui/selection.rs` | Selección de varios clips (Ctrl o Mayús + clic, recuadro) y sus acciones: mover, eliminar, duplicar, copiar y pegar |
| `clipboard.rs` | Copias exactas de clips y movimientos en grupo sobre el motor; cada acción se deshace en un paso |
| `ui/files.rs` | Acciones de archivo: nuevo, abrir, guardar, recientes y recuperación |
| `ui/style.css` | Todo el CSS |

El grabador (`recorder.rs`) usa el `ffmpeg.exe` que acompaña a la app: captura un
monitor con `ddagrab`, el micrófono con DirectShow y el audio del sistema con WASAPI
(`system_audio.rs`, que lo envía a FFmpeg por un puerto local). Escribe en MKV, legible
aunque se interrumpa, y al detener alinea los sonidos con la imagen, los mezcla y deja
un MP4 en `Videos\CoupCat\Grabaciones`.

Las miniaturas de los efectos (`fx_cards.rs`) las dibuja el motor (`concat-host/src/cards.rs`, compilado
dentro de la app) sobre una foto de ejemplo (`assets/fx-cat.jpg`) con la GPU, en segundo plano, y se guardan
en `%LOCALAPPDATA%\CoupCat\cache`. Los efectos que cambian con el tiempo guardan además unos fotogramas
que se reproducen al pasar el ratón.

El sonido de la vista previa lo pone el reproductor del motor
(`concat-host/src/playback.rs`, compilado dentro de la app): mezcla todos los clips
audibles como la exportación, y su reloj es el que sigue la imagen.

Las formas básicas (`shapes.rs`) se dibujan como los títulos, y el clip seleccionado se mueve arrastrándolo en el
reproductor (`ui/place.rs`).

Las pegatinas (`stickers.rs`) son imágenes con transparencia que se ponen sobre el vídeo en el cursor; las
incluidas son de Noto Emoji (ver `THIRD_PARTY_NOTICES.md`).

Las demás piezas (`editor.rs`, `monitor.rs`, `effects.rs`, `text.rs`, `captions.rs`,
`cutout.rs`, `export.rs`, `project_file.rs`…) son la lógica que la interfaz usa. Una región es
una función normal que recibe `&Ctx` y devuelve el `rsx!` de esa zona.

## Modo agente (MCP)

Un agente como Claude Code o Codex puede editar el proyecto abierto.

1. En CoupCat: **Menú → Conectar un agente (MCP)…**, elige la carpeta de la que podrá importar archivos y activa el modo.
2. Pulsa **Copiar comando** (Claude Code) o **Copiar para config.toml** (Codex) y pégalo en tu agente.
3. Pídele, por ejemplo: «mira el proyecto, corta el primer clip en el segundo 5 y pon un título al inicio».

El servidor solo escucha en `127.0.0.1:47800`, pide una clave, está apagado al arrancar y cada cambio se deshace con Ctrl+Z. Quien tenga la clave puede editar el proyecto mientras el modo esté activo. También puede ver fotogramas del lienzo y transcribir lo que se dice en un clip (con el modelo de voz `ggml-base.bin` junto al ejecutable). Los fotogramas y textos que pida se envían al servicio de tu agente. Además puede detectar silencios y cortarlos, quitar muletillas a partir de la transcripción (tiempos aproximados; el modelo a veces no escribe los «eh»), pasar el proyecto a vertical y exportar un MP4 nuevo en la carpeta permitida, sin sobrescribir ([#67](https://github.com/MorionTutoriales/CoupCat/issues/67)).

## Exportar solo una parte

Selecciona uno o varios clips en la línea de tiempo, pulsa el botón secundario
sobre uno de ellos y elige **Exportar**. Sale un solo vídeo con ellos, en su
orden y sin los huecos; la música o los títulos de otras pistas salen solo si
también están seleccionados.

## Importar archivos

Con el botón **＋ Importar** o arrastrando vídeos, audios e imágenes desde el
Explorador de Windows a cualquier parte de la ventana. Quedan en la librería; de
ahí se arrastran a la línea de tiempo.

## Momentos de una partida larga, con el agente

Activa el modo agente, pulsa **Copiar pedido** en la fila *Momentos* y pégalo en
tu agente. El agente transcribe el audio en tu equipo, cruza las reacciones
fuertes con lo que se dijo alrededor y te envía sus propuestas al panel de
momentos, con título, categoría y puntuación de historia y emoción. Nada cambia
en la línea de tiempo hasta que marques las que quieras y pulses **Dejar**
(Ctrl+Z devuelve el clip entero).

La transcripción se hace una sola vez por archivo y queda en
`%LOCALAPPDATA%\CoupCat\transcripciones`. El texto que lee el agente se envía a su
servicio. Con un solo micrófono y varias personas habrá errores, menos con la
opción de tarjeta gráfica descrita más abajo.

## Momentos destacados

Para sacar lo mejor de una grabación de horas: selecciona el clip, pulsa **✨ Momentos** → **Buscar**, revisa la lista (cada fila lleva el cabezal a ese punto) y pulsa **Dejar** para quedarte solo con los marcados, uno tras otro. Ctrl+Z devuelve el clip entero.

Busca por el sonido: tramos que suben sobre lo habitual y se mantienen, como las risas de una mesa. No distingue una risa de otro ruido. Todo se hace en tu equipo. Un agente puede pedir lo mismo con el modo MCP.

## Voz con la tarjeta gráfica (opcional)

La transcripción larga que usa el agente puede hacerse en la tarjeta gráfica y
con un modelo bastante más preciso. En una RTX 4070 de portátil, 5 minutos de una
partida tardaron 27 segundos; con el mismo modelo solo en el procesador, casi 18
minutos.

1. Instala Vulkan SDK (`winget install KhronosGroup.VulkanSDK`).
2. En el *shell* de desarrollador de Visual Studio, dentro de `src`:

   ```powershell
   $env:CMAKE_GENERATOR = "Ninja"
   $env:CARGO_TARGET_DIR = "D:\cc-gpu"
   cargo build --release -p coupcat-desktop --features gpu
   ```

   La carpeta de salida debe tener una ruta corta: con la habitual, la
   compilación de Vulkan falla en Windows por rutas demasiado largas. El
   ejecutable queda en `D:\cc-gpu\release`.

3. Descarga `ggml-large-v3-turbo-q5_0.bin` (unos 570 MB) de
   [ggerganov/whisper.cpp](https://huggingface.co/ggerganov/whisper.cpp) y ponlo
   junto a `coupcat.exe`.

Sin ese archivo, o sin tarjeta, se usa `ggml-base.bin` como siempre. La versión
compilada con `gpu` necesita el controlador de la tarjeta (Vulkan) para abrir.

## Compilar en Windows

Compila con la **cadena de herramientas MSVC**, desde una *Developer Shell* de Visual
Studio (necesita `cl.exe`/`link.exe` y las cabeceras de MSVC para FFmpeg, ONNX Runtime
y whisper.cpp). La versión fijada (`rust-toolchain.toml`) resuelve al host MSVC;
`src/.cargo/config.toml` configura `FFMPEG_DIR` y `libclang`.

```powershell
$vc = "C:\Program Files\Microsoft Visual Studio\2022\Community"
Import-Module (Join-Path $vc "Common7\Tools\Microsoft.VisualStudio.DevShell.dll")
Enter-VsDevShell -VsInstallPath $vc -SkipAutomaticLocation -DevCmdArguments "-arch=x64 -host_arch=x64"
cd src
cargo run -p coupcat-desktop
```

Las dependencias locales bajo `third_party/` (ignoradas por Git, se descargan en cada
máquina): una **build de desarrollo compartida de FFmpeg** (BtbN), **ONNX Runtime**
(`onnxruntime-win-x64`, para el recorte de fondo — cargado dinámicamente) y un
**modelo de Whisper** (`ggml-base.bin`, para los subtítulos). `build.rs` copia las DLL
y el modelo junto al ejecutable automáticamente, y `scripts\package.ps1` arma un
`dist\CoupCat\` autocontenido para distribuir. `libclang` viene de Doxygen.

## Hoja de ruta

- **M0 — Andamiaje ✅** Motor derivado, cadena de herramientas de Windows, FFmpeg
  conectado, el motor base compila.
- **M1 — Shell de escritorio ✅** Ventana en Dioxus: importar, línea de tiempo y
  previsualización con reproducción.
- **M2 — Edición básica ✅** Recortar / dividir / mover (arrastrando con el ratón),
  multipista, deshacer/rehacer, previsualización compuesta, exportar MP4.
- **M3 — Filtros y efectos ✅** 162 efectos de shader con parámetros ajustables,
  texto/títulos y transiciones centradas al estilo CapCut.
- **M4 — IA en el dispositivo ✅** Eliminación de fondo (recorte de personas) y
  subtítulos automáticos (whisper.cpp), ambos locales. Cadena de herramientas MSVC.
- **M5 — Web App.** Objetivo WASM (WebCodecs / WebGPU) para navegadores de Android.
- **M6 — Pulido y empaquetado.** En progreso: dependencias de ejecución agrupadas
  automáticamente, script de empaquetado, tamaño de ventana. Pendiente: instalador y
  marca/ícono definitivos.

## Agradecimientos

- Motor *Concat* — Jareer Abdullah y los colaboradores de Concat.
- CapCraft para Android — el equipo de ArtCraft y los colaboradores de CapCraft.
- CoupCat — los colaboradores de CoupCat.
