---
tab: 1) Información
title: IA Offline Portable en Rust para VS Code
icon: file-text
callout:
  label: Privacidad 100% Local
  text: Ejecuta modelos Qwen3-4B sobre llama.cpp junto a VS Code portable con protección criptográfica por hardware.
grid_title: Crates del Workspace Rust
grid:
  - icon: key
    title: cora-crypto
    text: Genera fingerprint del equipo y firma/valida licencias locales.
  - icon: shield
    title: cora-guard
    text: Lanzador principal (Cora.exe) con HUD web y supervisión de runtime.
  - icon: download
    title: cora-installer
    text: Instalador nativo (Instalar_Cora.exe) con UI y videos WebM.
  - icon: code-2
    title: Payload VS Code
    text: Incluye settings.json, contexto.md y extensión cora-local preconfigurada.
---

**cora-local** empaqueta una experiencia completa de asistente de programación offline usando **Rust**, **llama.cpp** y **VS Code portable**.

### Arquitectura de Crates

| Crate | Ruta | Responsabilidad |
| :--- | :--- | :--- |
| `cora-crypto` | `installer/crates/cora-crypto/` | Fingerprint hardware y criptografía de licencia |
| `cora-guard` | `installer/crates/cora-guard/` | Runtime protegido y HUD interactivo |
| `cora-installer` | `installer/crates/cora-installer/` | Asistente visual de instalación con videos `assets/videos/*.webm` |
