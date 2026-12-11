# RemoteConnect

Aplicación de escritorio remoto ultrarrápida y de código abierto estilo **AnyDesk / RustDesk**, construida en **Rust + Tauri v2 + React** con conexión directa **WebRTC P2P**, cifrado de extremo a extremo (**ECDH P-256 + HKDF-SHA256 + AES-256-GCM**), servicio nativo de Windows para **UAC / pantalla de bloqueo** y soporte **Android Host**.

## Funcionalidades principales

- **Conexión P2P directa (WebRTC DataChannels):** una vez establecida la señalización, el video, audio, voz y control viajan directamente entre equipos sin pasar por el servidor relay.
- **Cifrado de extremo a extremo (E2E):** intercambio de claves efímeras ECDH P-256 + HKDF-SHA256 + AES-256-GCM. El servidor de señalización/relay nunca tiene acceso a las claves ni a los frames descifrados.
- **Video H.264 + multi-monitor:** captura optimizada en Windows (`win_gdi` sin alocaciones por frame) y multiplataforma (`xcap`), selector de monitores y control de FPS/calidad/bitrate.
- **Servicio de Windows (`RemoteConnectSvc`):** ejecución como `LocalSystem` para controlar pantalla de bloqueo (`Winlogon`), inicio de sesión con PIN/contraseña y ventanas UAC.
- **Host y Visor Android:** soporte para controlar dispositivos Android mediante `ScreenCaptureService` y `AccessibilityService`, además de visor móvil.
- **Audio del sistema + llamada de voz P2P + chat:** streaming de audio del host (`cpal`/WASAPI), llamada de voz bidireccional con supresión de eco y chat integrado.
- **Portapapeles inteligente y transferencia de archivos:** sincronización bidireccional de texto, copiar/pegar archivos directamente con `Ctrl+C` / `Ctrl+V` (`CF_HDROP`) y gestor de archivos por bloques.
- **Permisos granulares y grabación local:** aprobación interactiva por sesión (input, audio, portapapeles, archivos), acceso desatendido por PIN, libreta de dispositivos y grabación local de sesiones.
- **Visor web integrado:** sirve el cliente web directamente desde el propio binario del servidor Rust (`--web-dir`).

## Arquitectura

Por defecto las sesiones usan únicamente conexiones directas WebRTC: el servidor
participa en el registro y la señalización, pero no transporta el video ni el
control. Si la red o el firewall impiden la conexión directa, se puede activar
explícitamente «Forzar modo Relay TURN» en Configuración; en ese modo TURN sí
transporta el tráfico de la sesión.

- **`crates/protocol`** (`remoteconnect-protocol`): Mensajes de señalización, protocolo de sesión y cifrado E2E interoperable con WebCrypto.
- **`crates/server`** (`remoteconnect-server`): Servidor de rendez-vous y relay ciego en Rust (`axum` + `tokio` + WebSockets).
- **`crates/agent`** (`remoteconnect-agent`): Agente nativo en Rust (captura de pantalla, H.264, WebRTC P2P, control de mouse/teclado, audio/voz, portapapeles y transferencia de archivos). Puede correr standalone o embebido en Tauri.
- **`app/`**: Aplicación de escritorio y Android con **Tauri v2 + React + TypeScript** (Host + Visor).

## Inicio rápido

### 1. Iniciar el servidor propio en Rust

```powershell
cargo run -p remoteconnect-server -- --bind 0.0.0.0:8080
```

Con token de autenticación privado (recomendado para producción):

```powershell
cargo run -p remoteconnect-server -- --bind 0.0.0.0:8080 --auth-token "mi-secreto-seguro"
```

### 2. Ejecutar la app de escritorio (Tauri v2)

```powershell
cd app
npm install
npm run tauri dev
```

### 3. (Opcional) Ejecutar el Agente Standalone

Ideal para servidores o PCs sin interfaz gráfica abierta:

```powershell
cargo run -p remoteconnect-agent -- --server ws://127.0.0.1:8080/ws --pin 123456
```

### 4. (Opcional) Servir el Visor Web desde el servidor Rust

```powershell
cd app && npm run build
cd ..
cargo run -p remoteconnect-server -- --bind 0.0.0.0:8080 --web-dir app/dist
```

Luego abre `http://127.0.0.1:8080` desde cualquier navegador (PC o móvil).

## Configuración de CI/CD (Android Release Signing)

El workflow `.github/workflows/release.yml` firma el APK usando el certificado público en `.github/android-signing/release.x509.pem` y la clave privada almacenada de forma segura en el secret de GitHub Actions **`ANDROID_RELEASE_KEY_B64`** (contenido de `release.pk8` codificado en Base64 en una sola línea).
