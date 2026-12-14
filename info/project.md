---
ficha_version: 2
slug: cora-local
title: cora-local
version: 1.0.0
owner: SKRIFNA
category: IA / MCP
status: activo
visibility: public
featured: true
source: github
repo: skrifna4-lab/cora-local
branch: main
license: MIT / Open-Source
build: passing
icon: cpu
images:
  cover: cover.webp
  og: og.jpg
  card: card.webp
diagram:
  title: ECOSISTEMA CORA LOCAL EN RUST + LLAMA.CPP
  footer: cora-installer · cora-guard HWID · cora-crypto · VS Code
  nodes:
    - id: inst
      name: Instalar_Cora.exe
      role: Instalador Rust
      tip: UI cyberpunk + videos WebM embebidos
    - id: guard
      name: Cora.exe (Guard)
      role: Lanzador HWID
      tip: Valida licencia por fingerprint hardware
      accent: true
    - id: llm
      name: llama.cpp (Qwen3-4B)
      role: Inferencia Offline
      tip: Motor IA local 100% sin internet
    - id: vsc
      name: VS Code Portable
      role: Extensión Cora
      tip: Autocompletado y chat privado en editor
  edges:
    - from: inst
      to: guard
      label: Despliegue portable
    - from: guard
      to: llm
      label: Runtime protegido
      accent: true
    - from: llm
      to: vsc
      label: API Localhost
specs:
  platform: Rust / Cargo / llama.cpp
  delivery: Instalador Portable Win64
  rating: 5
deliverables:
  - "Workspace Rust: cora-crypto, cora-guard y cora-installer"
  - HUD gráfico con secuencia de videos WebM embebidos
  - Protección por huella de hardware (fingerprint) y licenciamiento offline
stack:
  - name: Rust
    ext: .RS
    role: "3 crates: crypto, guard, installer"
    version: "2021"
    icon: default
  - name: llama.cpp
    ext: GGUF
    role: Inferencia Qwen3-4B offline
    version: Local
    icon: python
  - name: HTML/WebM
    ext: UI
    role: HUD interactivo del instalador
    version: Win32
    icon: astro
ecosystem:
  - Rust Crates
  - VS Code Portable
  - Qwen3-4B Local
cta:
  title: Iniciar implementación
  badge: Disponible
  text: ¿Necesitas adaptar o desplegar este proyecto en tu propia infraestructura? Solicita soporte directo.
  guarantees:
    - icon: shield
      label: Soporte 1-a-1
    - icon: refresh-cw
      label: Updates incluidos
request_options:
  - Instalación y configuración asistida
  - Despliegue dedicado en VPS / Docker
  - Adaptación personalizada a tu flujo
card:
  summary: Sistema portable de IA local para VS Code (Qwen3-4B / llama.cpp) con instalador cyberpunk y lanzador protegido por hardware en Rust.
  tag: IA / MCP
  icon: cpu
---
