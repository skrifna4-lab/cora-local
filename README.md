# Cora Local — VS Code Portable + IA Local (Qwen3-4B / llama.cpp)

Sistema portable de inteligencia artificial local para programación dentro de Visual Studio Code, con instalador nativo en Rust (`Instalar_Cora.exe`) y lanzador de control cyberpunk (`Cora.exe`) protegido por hardware.

## Estructura del repositorio

- `payload/cora/` — Configuración por defecto (`configuracion.json`, `contexto.md`, `settings.json`), extensión compilada `cora-local-1.0.3.vsix` y código fuente en `extension-src/`.
- `payload/proyectos/.github/copilot-instructions.md` — Instrucciones sincronizadas para el chat integrado.
- `assets/videos/` — Videos transparentes del avatar Cora (VP9 con canal alfa + Opus) embebidos en los ejecutables.
- `installer/` — Workspace en Rust:
  - `crates/cora-crypto`: Verificación de clave de acceso (PBKDF2-HMAC-SHA256), huella de hardware (PC o USB) y cifrado/sellado de licencia AES-256-GCM (`cora/licencia.enc`).
  - `crates/cora-guard`: Binario `Cora.exe` (HUD de control morado/rosa neón sin `.bat` ni `.ps1`) que valida la licencia de hardware, inicia `llama-server.exe` y abre VS Code portable en modo offline.
  - `crates/cora-installer`: Binario `Instalar_Cora.exe` que autentica al instalador, descarga este repositorio, VS Code portable, `llama.cpp` y el modelo `Qwen3-4B-Q4_K_M.gguf`, despliega `Cora.exe` y sella `licencia.enc` al dispositivo elegido.

## Seguridad y portabilidad

- **Modo PC:** Vincula `cora/licencia.enc` mediante AES-256-GCM al identificador físico del equipo (UUID, placa, procesador y `MachineGuid`).
- **Modo USB / Disco Portable:** Vincula `cora/licencia.enc` al número de serie físico del dispositivo USB o disco externo, permitiendo llevarlo entre computadoras sin permitir copias en otros dispositivos.
- Sin archivos `.bat` ni `.ps1` expuestos en la instalación final.
