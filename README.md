<div align="center">
  <img src="public/app-icon.png" alt="DisCrab V2 Logo" width="128" height="128" />

  # DisCrab V2 (100% Pure Rust Desktop)
  **Streamer P2P Ultra-Leve em Rust Nativo — `eframe` + `wgpu` + `iroh` QUIC + WASAPI + OpenH264 / Media Foundation**

  *Zero Tauri • Zero Node.js em runtime • Zero WebView2 • Zero `cloudflared.exe` • Um único executável portátil (~10–18 MB).*

  [![Download Última Release](https://img.shields.io/github/v/release/MiguelNS101/DiscrabV2?label=Download%20DisCrab%20V2&color=06b6d4&style=for-the-badge)](https://github.com/MiguelNS101/DiscrabV2/releases/latest)
  [![Build & Auto-Release](https://img.shields.io/github/actions/workflow/status/MiguelNS101/DiscrabV2/build-exe.yml?label=GitHub%20Actions&style=for-the-badge)](https://github.com/MiguelNS101/DiscrabV2/actions)
</div>

---

## Principais Recursos & Novidades

### Modo Overlay Nativo (Estilo Steam / Discord)
- **HUD Flutuante com Desfoque Real:** Abre suavemente por cima de qualquer jogo ou aplicativo com desfoque Gaussiano, escurecimento progressivo (*ease-out*) e cards flutuantes — completamente oculto da Barra de Tarefas e do `Alt+Tab` (`WS_EX_TOOLWINDOW`) e centralizado automaticamente no monitor ativo.
- **Atalho Global 100% Customizável:** Grave **qualquer tecla única** (`F8`, `Insert`, `Home`, `` ` ``, etc.) ou **combinação de teclas** (`Ctrl + Shift + X`, `Alt + Z`, `Shift + F1`, etc.) direto no painel de transmissão ou na barra inferior do Overlay, além dos 4 presets rápidos (`Alt + Shift + D`, `Ctrl + Shift + D`, `Shift + F1`, `Alt + O`).
- **Compartilhamento em 1 Clique:** Detecta automaticamente a janela/jogo em primeiro plano antes de abrir o Overlay para iniciar a transmissão com áudio isolado sem sair do jogo.

### Vídeo GPU de Alta Fluidez (720p / 1080p / 1440p @ 30 & 60 FPS)
- **Captura Nativa Multi-Fonte:** Windows Graphics Capture (WGC) para monitores ou janelas específicas + múltiplas webcams e placas de captura USB/HDMI (`nokhwa`) simultâneas.
- **Prévia Local Desacoplada & Zero Upscale:** A prévia de quem transmite roda em thread independente do codificador H.264 (fluidez total mesmo em 1080p/1440p) e evita upscale desnecessário além da resolução nativa capturada. Ao dar `Alt+Tab` em jogos, a prévia local pausa automaticamente para economizar GPU enquanto a transmissão segue ativa.
- **Shader GPU `wgpu` / WGSL Nativo (Cor Fiel sRGB):** Ajustes em tempo real na GPU sem custo de CPU — Brilho, Contraste, Gama real, Saturação, Temperatura, Espelhamento e **HDMI 16–235 Range Fix** para placas de captura escuras, com presets salvos individualmente por stream.
- **Interface Ultrarresponsiva & Pop-Outs Nativos:** Renderização `wgpu` sem trava de VSync (`AutoNoVsync`, latência de 1 frame) para movimentação instantânea da janela, além de **Janelas Pop-Out** independentes com botão *Sempre no Topo* (`Pin`).

### Áudio Isolado WASAPI (Zero Eco do Discord)
- **Exclusão Automática do Discord:** Captura o áudio da janela selecionada, de múltiplos aplicativos escolhidos ou do sistema inteiro **removendo automaticamente a árvore de processos do Discord por padrão** (com opção explícita caso deseje incluí-lo).
- **Suporte a Microfone / Placa HDMI:** Permite capturar entrada de áudio dedicada (ex: áudio USB de placas de captura), com visualizador de espectro em tempo real, reamostragem automática para 48 kHz e jitter buffer anti-engasgo com recuperação suave sem estalos.

### Rede 100% P2P QUIC (`iroh`) & Anti-Ping
- **Salas Fixas com Descoberta Automática (WAN + LAN):** Entre com seus amigos apenas usando **Nome + Senha** da sala (com descoberta automática via WAN Rendezvous + LAN UDP + troca de `PeerList` em malha e salas favoritas salvas no login).
- **Convites Diretos (`DC2_*`) e Deep Links (`discrab://`):** Copie e cole convites com `Ctrl+V` direto na tela inicial ou abra links `discrab://` com encaminhamento automático de instância única.
- **Baixa Latência & Proteção de Ping em Jogos:** Hole-punching P2P direto com relay criptografado automático de fallback, vídeo em streams QUIC ordenados com recuperação instantânea de keyframe (PLI), áudio em datagramas e **Controlador Anti-Ping** (*Anti-Ping 10 Mbps*, *Fluido 18 Mbps*, *Máxima 45 Mbps*) + **Inspetor de Saúde P2P** (RTT, perda de pacotes e rota Direta/Relay).

### Chat P2P, Anti-Tela Preta & Personalização
- **Chat P2P Integrado:** Mensagens em tempo real, **prints colados direto da área de transferência (`Ctrl+V`)**, **envio de arquivos via arrastar e soltar (drag-and-drop)** sem limite artificial e seletor de **Kaomojis**.
- **Anti-Tela Preta & Modo Navegador Anti-DRM:** Proteção DWM opcional (opt-in) e lançador de navegador com flags anti-MPO/DRM para assistir Crunchyroll, Netflix, Disney+ e Prime Video com amigos sem tela preta.
- **Temas Nativos & Toasts:** Presets prontos (*Cyberpunk Cyan*, *OLED Pitch Black*, *Crimson Esports*, *Emerald Terminal* e mais), customização livre de cores/cantos/escala e alertas discretos de entrada/saída de participantes.

### Auto-Atualizador Nativo Blindado
- Conectado diretamente às Releases oficiais de [`MiguelNS101/DiscrabV2`](https://github.com/MiguelNS101/DiscrabV2/releases/latest).
- Verifica atualizações silenciosamente ao abrir, exibe notas da versão e barra de progresso, valida assinatura PE (`MZ`) e integridade total dos bytes baixados, aguarda o encerramento real do processo antigo via PowerShell UTF-8 (compatível com pastas com acentos/espaços, retry contra travas do Windows Defender e elevação UAC se necessário) e reabre a nova versão automaticamente.

---

## Como Usar

1. Baixe o **`DisCrabV2-Portable.exe`** na página de [Releases](https://github.com/MiguelNS101/DiscrabV2/releases/latest) (nenhuma instalação necessária).
2. Escolha seu apelido e entre em uma **Sala Fixa** (Nome + Senha) ou cole um convite `DC2_*` com **`Ctrl+V`**.
3. Clique em **Transmitir** para selecionar Tela, Janela ou Placa HDMI/Webcam, escolher resolução/FPS e configurar o áudio isolado.
4. Pressione **`Alt + Shift + D`** (ou o atalho personalizado que você gravar) dentro de qualquer jogo para abrir o **Modo Overlay**.

---

## Arquitetura (6 Crates Rust)

| Crate | Responsabilidade |
|---|---|
| `crates/discrab-core` | Modelos de sala, criptografia `BLAKE3` + tickets `DC2_*`, atalhos customizáveis do Overlay, temas, presets de cor GPU, `AntiPingController`, Kaomojis e persistência local. |
| `crates/discrab-platform` | **WASAPI Process Loopback**, enumeração Win32 de janelas/primeiro plano, hotkey global `RegisterHotKey`, **desfoque Gaussiano + estilo DWM do Overlay**, Anti-Tela Preta, protocolo `discrab://`, instância única TCP e **auto-atualizador nativo PowerShell UTF-8**. |
| `crates/discrab-net` | Malha P2P sobre **`iroh` (QUIC + NAT traversal)** + **`iroh-gossip`** + descoberta WAN/LAN de Salas Fixas, vídeo ordenado por peer, datagramas de áudio e chat/arquivos confiáveis. |
| `crates/discrab-media` | Captura WGC (`windows-capture`), multi-câmeras/HDMI (`nokhwa`), **H.264 Media Foundation MFT + OpenH264 (SIMD)** com conversor YUV/I420 otimizado e motor de áudio `cpal` (IMA-ADPCM 4:1 / Opus opcional) com reamostragem 48 kHz e jitter buffer. |
| `crates/discrab-ui` | Interface nativa **`eframe` (`egui` + `egui_wgpu`)** frameless, shader WGSL sRGB-correto, **Overlay HUD + gravador de atalho livre**, Pop-Outs nativos, inspetor de saúde P2P e chat com drag-and-drop + `Ctrl+V`. |
| `crates/discrab-app` | Binário executável final (`discrab-v2.exe`), orquestração Tokio, pipeline desacoplado de prévia/codificação/decodificação e ícone nativo embutido. |

---

## Como Compilar Localmente (Windows 10/11)

### Pré-requisitos
- **Rust & Cargo** ([rustup.rs](https://rustup.rs))
- **Visual Studio C++ Build Tools** (MSVC x64)
- **NASM** (opcional/recomendado para aceleração SIMD do OpenH264)

### Compilação 1-Clique
Execute **`CONSTRUIR_APP.bat`** (ou `./builder.ps1` no PowerShell). O executável portátil único será gerado em `PRONTO_PARA_USAR/DisCrabV2-Portable.exe`.

### Via Linha de Comando
```bash
# Rodar testes unitários do workspace Rust
cargo test --workspace --lib

# Compilar executável portátil otimizado (LTO + strip)
cargo build --release --bin discrab-v2

# (Opcional, se possuir CMake instalado) Compilar com áudio Opus 160kbps
cargo build --release --bin discrab-v2 --features discrab-media/opus
```

---

## GitHub Actions CI/CD (Auto-Release)

O workflow `.github/workflows/build-exe.yml` executa automaticamente a cada push na `main`/`master` ou tag `v*`:
1. **`resolve-release`**: resolve a versão e a tag automaticamente a partir do `Cargo.toml` ou da tag `v*` enviada.
2. **`check-linux`**: valida traits Linux (`cargo check --workspace`) e testes unitários (`cargo test --workspace --lib`).
3. **`build-windows`**: instala NASM (SIMD OpenH264), sincroniza a versão do binário com a tag da release, roda testes nativos no Windows e compila **`DisCrabV2-Portable.exe`** + **`SHA256SUMS.txt`**.
4. **`publish-release`**: publica ou atualiza automaticamente a Release **Latest** em [`MiguelNS101/DiscrabV2`](https://github.com/MiguelNS101/DiscrabV2/releases/latest), conectada ao auto-atualizador interno do app.

---

## Licença

Distribuído sob a licença **Apache 2.0**.
