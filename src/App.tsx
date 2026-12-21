import { Cpu, Layers, Monitor, Radio, ShieldCheck, VolumeX } from 'lucide-react';

const CRATES = [
  {
    name: 'crates/discrab-core',
    role: 'Salas P2P, criptografia BLAKE3, tickets DC2, atalhos do Overlay, temas e Anti-Ping.',
  },
  {
    name: 'crates/discrab-platform',
    role: 'WASAPI Process Loopback (sem Discord por padrão), Win32 RegisterHotKey, desfoque Acrylic/DWM e Auto-Updater.',
  },
  {
    name: 'crates/discrab-net',
    role: 'Malha P2P nativa em iroh QUIC + iroh-gossip com datagramas de baixa latência e relay de fallback.',
  },
  {
    name: 'crates/discrab-media',
    role: 'Captura WGC (tela e janela), multi-câmeras/HDMI (nokhwa), H.264 Media Foundation + OpenH264 e áudio cpal.',
  },
  {
    name: 'crates/discrab-ui',
    role: 'UI nativa eframe/wgpu, shader WGSL de cor/HDMI 16-235, Pop-Out nativo e Modo Overlay com desfoque.',
  },
  {
    name: 'crates/discrab-app',
    role: 'Binário executável único (DisCrabV2-Portable.exe) com runtime Tokio e ícone nativo embutido.',
  },
];

const HIGHLIGHTS = [
  {
    icon: Layers,
    title: 'Overlay Acrylic Centralizado',
    desc: 'Aperte Alt+Shift+D sobre qualquer jogo para abrir o HUD translúcido com desfoque nativo e compartilhar a janela ativa em 1 clique.',
  },
  {
    icon: VolumeX,
    title: 'Zero Eco do Discord',
    desc: 'Captura de janela já isola o áudio WASAPI automaticamente, excluindo o Discord por padrão (com checkbox opcional).',
  },
  {
    icon: Radio,
    title: '100% P2P QUIC (iroh)',
    desc: 'Sem Cloudflared, sem WebView2 e sem servidor intermediário pago: hole-punching direto com relay criptografado.',
  },
  {
    icon: Monitor,
    title: 'Multi-Fonte em GPU',
    desc: 'Transmita tela, janela específica, webcam ou placa de captura HDMI com shader WGSL (gama, brilho e 16-235).',
  },
];

export default function App() {
  return (
    <div className="min-h-screen bg-[#0b0e14] text-slate-100">
      <div className="mx-auto max-w-5xl px-6 py-12">
        <header className="flex flex-col items-center text-center">
          <img
            src="/app-icon.png"
            alt="DisCrab V2"
            className="h-24 w-24 drop-shadow-lg"
          />
          <h1 className="mt-5 text-3xl font-bold tracking-tight text-white sm:text-4xl">
            DisCrab V2
          </h1>
          <p className="mt-2 max-w-xl text-sm text-slate-400">
            Streamer P2P Desktop 100% Pure Rust — eframe + wgpu + iroh QUIC + WASAPI + Overlay
            Acrylic nativo.
          </p>
        </header>

        <section className="mt-10 grid gap-4 sm:grid-cols-2">
          {HIGHLIGHTS.map((item) => {
            const Icon = item.icon;
            return (
              <div
                key={item.title}
                className="rounded-xl border border-slate-800 bg-[#121620] p-5"
              >
                <div className="flex items-center gap-3">
                  <div className="flex h-9 w-9 items-center justify-center rounded-lg bg-cyan-500/15 text-cyan-400">
                    <Icon className="h-5 w-5" />
                  </div>
                  <h2 className="text-sm font-semibold text-white">{item.title}</h2>
                </div>
                <p className="mt-3 text-xs leading-relaxed text-slate-400">{item.desc}</p>
              </div>
            );
          })}
        </section>

        <section className="mt-8 rounded-xl border border-slate-800 bg-[#121620] p-6">
          <div className="flex items-center gap-2 text-sm font-semibold text-white">
            <Cpu className="h-4 w-4 text-cyan-400" />
            <span>Workspace Rust (6 Crates)</span>
          </div>
          <div className="mt-4 grid gap-3 sm:grid-cols-2">
            {CRATES.map((crate) => (
              <div
                key={crate.name}
                className="rounded-lg border border-slate-800/80 bg-[#0d1018] p-3.5"
              >
                <code className="text-xs font-semibold text-cyan-400">{crate.name}</code>
                <p className="mt-1.5 text-xs leading-relaxed text-slate-400">{crate.role}</p>
              </div>
            ))}
          </div>
        </section>

        <footer className="mt-8 flex flex-col items-center justify-between gap-3 rounded-xl border border-slate-800 bg-[#121620] px-6 py-4 text-xs text-slate-400 sm:flex-row">
          <div className="flex items-center gap-2">
            <ShieldCheck className="h-4 w-4 text-emerald-400" />
            <span>Compile no Windows 10/11 executando CONSTRUIR_APP.bat</span>
          </div>
          <code className="rounded bg-[#0b0e14] px-2.5 py-1 text-cyan-300">
            cargo build --release --bin discrab-v2
          </code>
        </footer>
      </div>
    </div>
  );
}
