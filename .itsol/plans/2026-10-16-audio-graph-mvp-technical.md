# Audio graph recorder (MVP) – plan techniczny

**Status:** Draft
**Workflow Mode:** governed
**Mode Source:** fallback-default
**Decision Authority:** user
**Scope:** current-task
**Artifact State:** draft
**Protected Constraints:** utworzenie zdalnego repozytorium, push, upublicznienie repo, publikacja wydań i wysyłka do notaryzacji Apple tylko po wyraźnej decyzji użytkownika; certyfikaty Developer ID i dane logowania Apple są sekretami CI dostarczanymi przez użytkownika, nigdy w repozytorium ani logach; aplikacja nie nawiązuje połączeń sieciowych; commity tylko po osobnej zgodzie użytkownika
**Execution Policy:** preset standard (źródło: agent-default); model balanced, reasoning medium (kontrola: advisory); max_subagents 2 (obie tożsamości użyte na research, ponownie używane do review planów), max_parallel 2, max_review_rounds 1 na artefakt; stop_after: implementation-reviewed; budget_escalation: ask. Implementacja z niezależnym review wycinków wymaga podniesienia limitów (patrz „Plan subagentów”)
**Done When:** plan zatwierdzony przez użytkownika; po implementacji: `cargo fmt --check`, `cargo clippy -D warnings` i `cargo test --workspace` przechodzą lokalnie i w CI na czterech runnerach; kryteria akceptacji pierwszego wydania z planu biznesowego zweryfikowane z dowodami; kryteria Windows/Linux zweryfikowane, jeśli etapy 5 i 6 wchodzą do wydania
**Authorization:** Pending explicit user approval
**Created:** 2026-10-16
**Business Plan:** `.itsol/plans/2026-10-16-audio-graph-mvp-business.md` (Approved 2026-10-16)
**Technical Approach:** wybór użytkownika na Technical Decision Gate 2026-10-16: własny silnik z zegarem sesji, jeden proces, przechwytywanie macOS w czystym Rust (objc2), własny edytor grafu na canvasie GPUI; domyślne podejścia (workspace, JSON, strumieniowe kodowanie, testy offline) przedstawione bez sprzeciwu
**Execution Mode:** Pending

## Cel implementacji

Zbudować od zera workspace Rust z aplikacją GPUI (gpui-kit 0.7.3), która realizuje plan biznesowy: graf bloków z sesjami równoległymi, silnik czasu rzeczywistego z kompensacją dryfu, przechwytywanie aplikacji i systemu kolejno na macOS, Windows i Linux, efekty DSP z odszumianiem RNNoise, zapis WAV/FLAC/Ogg Opus z odzyskiwaniem po awarii oraz listę nagrań z odtwarzaniem. Etapy 1–4 dają pierwsze wydanie na macOS, etapy 5 i 6 dodają Windows i Linux.

## Kontekst repozytorium

Repozytorium `/Users/nix/GIT/audio-recorder` jest puste (gałąź `main` bez commitów). Brak `.itsol.md`, manifestów, CI i konwencji, więc wszystkie konwencje ustala ten plan. Maszyna deweloperska: macOS 27.0.1, Apple Silicon, Xcode 27, lokalny Rust 1.95.0. Jedyne pliki w repo to plany w `.itsol/plans/`.

## Kontekst pamięci repozytorium

| Ścieżka/projekt | Źródło polityki | Tryb TDD | Wymagana weryfikacja | Ograniczenia |
| --- | --- | --- | --- | --- |
| `/` (cały workspace) | `.itsol.md` nieobecny | full | `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` | brak |
| `crates/capture` (backendy systemowe) | `.itsol.md` nieobecny | limited (logika mapowania procesów, stanów i formatów testowana jednostkowo; samo przechwytywanie przez API systemu wymaga prawdziwych zgód i urządzeń) | testy jednostkowe + `cargo test -p ar-capture --features integration -- --ignored` ręcznie na fizycznych maszynach | runnery CI nie mają urządzeń audio ani zgód TCC |
| `crates/app` (UI GPUI) | `.itsol.md` nieobecny | full dla logiki edytora i stanów (testy headless `gpui_kit::test`), limited dla wyglądu | testy headless + ręczny przegląd UI | brak |

## Wybrane podejście techniczne

Silnik: każda sesja ma własny wątek czasu rzeczywistego taktowany zegarem monotonicznym. Kwant przetwarzania to 240 ramek (5 ms przy 48 kHz). Wątek w każdym wybudzeniu przetwarza tyle kwantów, ile wynika z upływu czasu, więc rekordery dostają dokładnie tyle próbek, ile trwała sesja. Każde źródło (tap Core Audio, WASAPI, PipeWire, wejście cpal) pisze w swoim callbacku do bufora SPSC (`rtrb`). Wątek sesji czyta przez adaptacyjny resampler (`rubato`), którego współczynnik reguluje kontroler PI na podstawie poziomu bufora (cel: 2 kwanty ponad rozmiar bufora urządzenia, zakres korekty ±0,5%). Wyjścia na urządzenia działają odwrotnie: wątek sesji resampluje i pisze do bufora, a callback urządzenia tylko kopiuje. Graf jest kompilowany przy Run do płaskiej listy w kolejności topologicznej z prealokowanymi buforami. Parametry płyną przez atomiki, zmiany portów źródeł przez kolejkę komend z kanałem zwrotnym do zwalniania pamięci poza wątkiem RT.

Odrzucone: firewheel (taktowany wyjściem, przeznaczony do gier, i tak wymaga własnej obsługi wielu zegarów i nagrywania bez wyjścia); taktowanie urządzeniem wyjścia (dwa tryby pracy, więcej przypadków testowych za około 10 ms mniejsze opóźnienie).

Proces: jeden proces. Silnik działa w wątkach tła, UI w wątku głównym GPUI. Odrzucone: osobny proces silnika (IPC, cykl życia, przypisanie zgód TCC do procesu pomocniczego).

macOS: Core Audio process taps przez `objc2-core-audio` 0.3.2 (`CATapDescription`, `AudioHardwareCreateProcessTap`, prywatne urządzenie agregujące, IOProc). Odrzucone: moduł Swift z C ABI (dwa języki), ScreenCaptureKit (zgoda na nagrywanie ekranu).

Edytor: własny na GPUI. Bloki jako elementy `div` z absolutnym pozycjonowaniem, połączenia jako krzywe Béziera rysowane `canvas()` + `PathBuilder`, panele z komponentów gpui-kit. Odrzucone: gpui-flow i ferrum-flow (młode, ryzyko niezgodności z `gpui-pre`).

Domyślne decyzje przyjęte bez sprzeciwu: workspace z oddzielnymi crate'ami bez zależności od UI w rdzeniu; sesje w JSON z `schema_version`; rekorder koduje strumieniowo z flushem co sekundę i plikiem dziennika; testy silnika offline z fałszywym zegarem; narzędzia testowe w Rust.

Windows: crate `wasapi` 0.26.0, `AudioClient::new_application_loopback_client(pid, include_tree)`. Aplikacja: tryb include na procesie głównym z drzewem potomków. System: tryb exclude z PID własnego procesu. Linux: `pipewire` 0.10.1, strumień przechwytujący z `node.autoconnect=false` i ręcznymi łączami z portów wyjściowych węzłów aplikacji (System Audio to łącza ze wszystkich węzłów `Stream/Output/Audio` poza własnymi).

## Kontekst technologii

| Obszar | Wersja wykryta lub wybrana | Sprawdzone źródło | Decyzja | Ryzyko |
| --- | --- | --- | --- | --- |
| Rust | 1.99.1 stable (lokalnie 1.95.0) | `rustup check`, static.rust-lang.org 2026-10-15 | `rustup update`, przypięcie `1.99.1` w `rust-toolchain.toml`, edycja 2024 | brak |
| gpui-kit | 0.7.3 (2026-10-12) | crates.io, Cargo.toml repo longbridge/gpui-kit | użyć; zależy od `gpui-pre =0.3.9` | API przed 1.0, migawka Longbridge |
| cpal | 0.18.2 | crates.io, docs.rs | urządzenia wejścia/wyjścia na 3 systemach | brak powiadomień o zmianach urządzeń; odpytywanie co 1 s |
| objc2-core-audio / -types / -foundation / -app-kit / -av-foundation | 0.3.2 | crates.io, docs.rs | taps, listy procesów, ikony aplikacji, status zgody mikrofonu | mało przykładów w Rust |
| wasapi | 0.26.0 (2026-10-11) | docs.rs `AudioClient` | `new_application_loopback_client(pid, include_tree)` | część metod zwraca „Not implemented” w trybie loopback |
| Windows process loopback | min. Windows 10 Build 20348 | learn.microsoft.com `AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS` | wspierany Windows 11 | brak |
| windows | 0.62.2 | crates.io | timer wysokiej rozdzielczości, ikony, ustawienia prywatności | brak |
| pipewire / libspa | 0.10.1 | crates.io | backend Linux | przed 1.0, MainLoop nie jest `Send` |
| rubato | 5.0.1 | crates.io | resampler asynchroniczny ze zmiennym współczynnikiem | API 5.x do potwierdzenia w zadaniu T5 |
| rtrb | 0.4.0 | crates.io | bufory SPSC | brak |
| audio_thread_priority | 0.38.0 | crates.io | priorytet RT (macOS, MMCSS, RtKit) | RtKit może być niedostępny na Linux |
| biquad | 0.6.0 | crates.io | filtry EQ | brak |
| nnnoiseless | 0.5.2 (BSD-3) | crates.io | Speech Denoise, ramki 480 próbek @48 kHz | brak |
| hound | 3.5.1 (Apache-2.0) | crates.io | WAV | utrzymanie zastałe |
| flacenc | 0.5.1 (Apache-2.0) | crates.io, docs.rs | FLAC przez `encode_fixed_size_frame` | strumieniowanie i STREAMINFO do potwierdzenia w spike T18; zapas: `libflac-sys` (BSD-3) |
| opus / ogg | 0.4.0 / 0.9.2 | crates.io | kodowanie i dekodowanie Ogg Opus | libopus w C kompilowany z pakietu |
| symphonia | 0.6.1 (MPL-2.0) | crates.io | dekodowanie WAV/FLAC do odtwarzacza i przebiegów | brak pewności co do Opus; Opus dekodujemy przez `opus` |
| trash | 5.2.9 | crates.io | kosz systemowy | brak |
| directories | 6.0.0 | crates.io | katalogi danych i muzyki | brak |
| serde / serde_json / uuid / time / thiserror | 1.0.229 / 1.0.154 / 1.28.0 / 0.3.55 / 2.0.21 | crates.io | model i format plików | brak |
| tracing / tracing-subscriber / file-rotate | 0.1.44 / 0.3.23 / 0.8.0 | crates.io | logi z rotacją 5 × 10 MB | brak |
| crossbeam-channel | 0.5.17 | crates.io | zdarzenia poza RT | brak |
| proptest | 1.12.0 | crates.io | testy właściwości walidacji grafu | brak |
| cargo-packager | 0.11.8 | crates.io | DMG, instalator NSIS, AppImage, deb | ostatnie wydanie 2025-11 |

**Version Policy:** latest stable (nowy projekt), przypięte w `Cargo.lock` i `rust-toolchain.toml`.
**Internet Check:** wykonany 2026-10-16 (crates.io API, docs.rs, learn.microsoft.com, GitHub, rustup).

## Pliki i właściciele

Właściciel wszystkich ścieżek: agent główny (wykonanie inline, patrz „Plan subagentów”). Nazwy pakietów z prefiksem `ar-`, wszystkie `publish = false`.

| Ścieżka | Akcja | Cel |
| --- | --- | --- |
| `Cargo.toml` | Create | workspace, wspólne zależności i profile (`release` z `lto = "thin"`) |
| `rust-toolchain.toml` | Create | `channel = "1.99.1"`, komponenty `rustfmt`, `clippy` |
| `rustfmt.toml`, `clippy.toml`, `.gitignore`, `deny.toml` | Create | formatowanie, lint, kontrola licencji zależności (`cargo-deny`) |
| `LICENSE-MIT`, `LICENSE-APACHE`, `README.md`, `CONTRIBUTING.md`, `NOTICE` | Create | licencja, instrukcje, uwaga o zgodzie na nagrywanie, atrybucje |
| `.github/workflows/ci.yml` | Create | fmt, clippy, test, `cargo deny check` na macos-14, macos-15, windows-latest, ubuntu-24.04 |
| `.github/workflows/package.yml` | Create | pakiety; podpis macOS z sekretów; notaryzacja tylko w ręcznym `workflow_dispatch` z wejściem `notarize: true` |
| `crates/graph/` (`ar-graph`) | Create | model sesji, bloki, połączenia, walidacja, schemat JSON v1, migracje |
| `crates/dsp/` (`ar-dsp`) | Create | `AudioBuf`, miks, wygładzanie parametrów, Volume, Meter, Limiter, Compressor, Eq5, Denoise, crossfade bypass |
| `crates/engine/` (`ar-engine`) | Create | zegar, kompilacja grafu, runtime bloków, porty źródeł i wyjść, kompensacja dryfu, wątek sesji, telemetria, renderer offline |
| `crates/capture/` (`ar-capture`) | Create | trait backendu, backend testowy, `cpal` dla urządzeń, `macos/`, `windows/`, `linux/` |
| `crates/recorder/` (`ar-recorder`) | Create | pisarze WAV/FLAC/Ogg Opus, szablon nazw, kolizje, dziennik, przebiegi fali, odzyskiwanie |
| `crates/library/` (`ar-library`) | Create | indeks nagrań, „Missing”, zmiana nazwy, kosz, magazyn sesji, ustawienia, ścieżki |
| `crates/app/` (`audio-recorder`) | Create | aplikacja GPUI: okna, edytor, panele, inspektor, odtwarzacz, uprawnienia, pakowanie |
| `crates/app/resources/` | Create | `Info.plist` (fragmenty), `entitlements.plist`, ikony |
| `tools/analyze/` (`ar-analyze`) | Create | biblioteka i CLI: ciągłość, synchronizacja, RMS fragmentów |
| `tools/test-tone/` (`ar-test-tone`) | Create | odtwarzacz sygnału testowego (sinus 1 kHz + kliknięcia co 10 s) |
| `tools/sample-usage/` (`ar-sample-usage`) | Create | próbkowanie CPU i pamięci procesu co 1 s do CSV |
| `testdata/` | Create | `speech_pink_noise.wav` (fragment z LibriVox, domena publiczna, + wygenerowany szum różowy), `README.md` ze źródłem |

## Wymagane skille ITSOL

| Skill | Kiedy | Powód |
| --- | --- | --- |
| `itsol-feature-implementation` | cała implementacja | główny proces implementacji |
| `itsol-tdd-workflow` | przed każdą zmianą kodu produkcyjnego | RED-GREEN-REFACTOR |
| `itsol-current-tech-context` | T1, T5, T12, T18, T21, T23, T25 | API zależności przed 1.0 (gpui-pre, rubato 5, flacenc, pipewire, wasapi) |
| `rust-implementation` | wszystkie crate'y | ownership, wątki, błędy, real-time safety |
| `rust-review` | review każdego etapu | lock-free, unsafe w FFI, alokacje w RT |
| `rust-debugging` | trzaski, zakleszczenia, wycieki | diagnostyka |
| `ui-ux-workflow` | T8–T10, T13, T17, T21 | widoki i stany |
| `ui-component-architecture` | T8, T9 | podział encji GPUI i widoków |
| `ui-view-states-forms` | T9, T13, T17, T21 | stany bloków, formularze inspektora, puste stany |
| `ui-accessibility-motion` | T9, T17, T21 | klawiatura, fokus, AccessKit, animacja połączeń |
| `ui-performance-stability` | T10, T21 | odświeżanie mierników 30 Hz, długie listy |
| `ui-frontend-testing-qa` | T9, T10, T21 | testy headless i scenariusze ręczne |
| `security-supply-chain-review` | T1, T14, T24, T26 | licencje zależności, CI, pakiety |
| `security-secrets-config-review` | T14 | sekrety podpisu i notaryzacji w CI |
| `security-files-integrations-review` | T7, T20, T21 | operacje na plikach, nazwy, ścieżki, kosz |
| `itsol-self-review` | koniec każdego etapu | samodzielny przegląd przed oddaniem |
| `itsol-code-review-workflow` | review etapów | pokrycie obszarów review |
| `itsol-qa-handoff` | po etapach 4, 5, 6 | przekazanie scenariuszy QA na fizyczne maszyny |

## Przepływ danych i kontrakty

Model sesji (`ar-graph`, plik `sessions/<uuid>.json` w katalogu danych):

```json
{
  "schema_version": 1,
  "id": "4b8e…",
  "name": "Spotkania – Slack + Meet",
  "created_at": "2026-10-16T09:30:00Z",
  "blocks": [
    { "id": "a1…", "position": [120.0, 80.0], "enabled": true,
      "kind": "application",
      "params": { "app": { "display_name": "Slack", "macos_bundle_id": "com.tinyspeck.slackmacgap",
                           "windows_exe": null, "linux_binary": null } } },
    { "id": "b2…", "position": [420.0, 80.0], "enabled": true,
      "kind": "recorder",
      "params": { "format": { "codec": "flac", "bits": 24 }, "channels": "stereo",
                  "folder": null, "name_template": "{session} {date} {time}" } }
  ],
  "connections": [ { "from": "a1…", "to": "b2…" } ]
}
```

`kind` ∈ `application`, `system_audio`, `input_device`, `volume`, `meter`, `limiter`, `compressor`, `eq5`, `speech_denoise`, `output_device`, `recorder`. Parametry jako enum z `#[serde(tag = "kind", content = "params")]`. Urządzenia zapisane jako `{ "id": "<stabilny DeviceId cpal>", "name": "…" }` albo `"default"`.

Indeks nagrań (`ar-library`, `recordings.json`): `{ schema_version, items: [{ id, session_id, path, started_at, duration_ms, codec, bits, bitrate_kbps, sample_rate, channels, status: "complete"|"recording"|"recovered", peaks: "peaks/<id>.bin" }] }`. Zapisy atomowe (plik tymczasowy + `rename`). Jeden właściciel w procesie (`LibraryService` w osobnym wątku z kanałem komend), więc sesje równoległe nie piszą do pliku jednocześnie.

Dziennik nagrania: `<plik>.arpart` (JSON: id nagrania, kodek, start, sesja) tworzony przy starcie rekordera, usuwany po poprawnym zamknięciu.

Przebiegi fali: `peaks/<id>.bin`, pary min/max f32 na 100 ms, liczone w wątku zapisu w trakcie nagrania.

Kontrakty silnika (`ar-engine`):

```rust
pub const SAMPLE_RATE: u32 = 48_000;
pub const QUANTUM: usize = 240;

pub trait SourcePort: Send {            // wątek RT, bez alokacji
    fn read(&mut self, out: &mut AudioBuf, ctx: &ProcessCtx) -> SourceStatus; // Running | Waiting | Error(code)
}
pub trait SinkPort: Send {
    fn write(&mut self, input: &AudioBuf, ctx: &ProcessCtx);
}
pub trait Clock: Send { fn now_frames(&self) -> u64; fn wait_until(&self, frame: u64); }
pub enum EngineCommand { ReplaceSource { block: usize, port: Box<dyn SourcePort> }, Stop }
```

`ar-capture`:

```rust
pub trait CaptureBackend: Send + Sync {
    fn capabilities(&self) -> Capabilities;               // app_capture, system_capture, reason
    fn list_apps(&self) -> Result<Vec<AppInfo>>;           // nazwa, ikona PNG, identyfikator, uruchomiona
    fn list_inputs(&self) -> Result<Vec<DeviceInfo>>;
    fn list_outputs(&self) -> Result<Vec<DeviceInfo>>;
    fn open_app(&self, app: &AppRef) -> Result<Box<dyn CaptureStream>>;
    fn open_system(&self) -> Result<Box<dyn CaptureStream>>;
    fn open_input(&self, dev: &DeviceRef, ch: ChannelSel) -> Result<Box<dyn CaptureStream>>;
    fn open_output(&self, dev: &DeviceRef) -> Result<Box<dyn PlaybackStream>>;
    fn events(&self) -> Receiver<BackendEvent>;            // DevicesChanged, AppStarted, AppExited, PermissionDenied
}
```

Telemetria do UI: na blok `peak[2]`, `rms[2]` (f32 w `AtomicU32`), `clip: AtomicBool`, `state: AtomicU8`, `error: AtomicU16`; na sesję `frames: AtomicU64`, `underruns`, `overruns`. UI odpytuje co 33 ms przez `cx.spawn` z timerem i wywołuje `cx.notify()` tylko przy zmianie.

Budżet opóźnienia odsłuchu: bufor wejścia 5 ms + cel bufora wejściowego 10 ms + kwant 5 ms + cel bufora wyjściowego 10 ms + bufor wyjścia 5 ms + opóźnienie sterowników ok. 5–10 ms, razem około 40–45 ms. Speech Denoise dodaje 10 ms na swojej ścieżce (ramki 480 próbek).

macOS, wpisy w `Info.plist`: `NSAudioCaptureUsageDescription`, `NSMicrophoneUsageDescription`, `LSMinimumSystemVersion = 14.2`. Uprawnienie hardened runtime: `com.apple.security.device.audio-input`.

## Reguły logiczne i rozgałęzienia

Graf (`ar-graph::validate`):
- jeśli połączenie tworzy cykl (DFS od `to` osiąga `from`), odrzuć z `GraphError::Cycle`;
- jeśli `from == to`, połączenie istnieje albo `to` jest źródłem, albo `from` jest wyjściem, odrzuć z odpowiednim błędem;
- jeśli sesja działa, każda zmiana struktury zwraca `GraphError::SessionRunning` („Stop the session to edit connections”);
- jeśli Recorder nie ma wejścia, kompilacja oznacza go `Warning(NoInput)`, a rekorder nie otwiera pliku;
- jeśli `schema_version` pliku sesji jest wyższa od obsługiwanej, sesja nie jest otwierana („Created by a newer version”); niższa wersja przechodzi przez migracje.

Silnik:
- jeśli bufor źródła jest pusty (Waiting, Error, niedobór), blok daje ciszę, licznik niedoborów rośnie, a po powrocie danych bufor napełnia się do celu i sygnał wchodzi z 5-milisekundowym fade-in;
- jeśli bufor jest przepełniony, najstarsze ramki są odrzucane, licznik przepełnień rośnie, a kontroler PI zwiększa współczynnik;
- jeśli blok ma `enabled = false`, wyjście = wejście, a przełączenie robi crossfade 10 ms;
- jeśli parametr się zmienia, DSP wygładza go jednobiegunowo w 20 ms;
- jeśli suma wejść przekracza 0 dBFS, ustaw `clip`; obcięcie tylko przy konwersji do formatów całkowitych w rekorderze;
- jeśli źródło jest mono, kopiuj na oba kanały; Recorder mono zapisuje (L+R)/2;
- jeśli kilka wybudzeń jest opóźnionych, wątek nadrabia kwanty po kolei aż do bieżącego czasu (bez pomijania próbek w rekorderach).

Nadzorca sesji (wątek poza RT):
- `AppExited` dla aplikacji bloku → stan Waiting, port zastąpiony portem ciszy; `AppStarted` z pasującym identyfikatorem → nowy strumień i `EngineCommand::ReplaceSource`;
- `DevicesChanged`: zniknięcie urządzenia bloku → Error („Device disconnected”); pojawienie się urządzenia o tym samym `DeviceId` → ponowne otwarcie; `"default"` → przełączenie na nowe urządzenie domyślne;
- stare porty wracają kanałem zwrotnym i są zwalniane w nadzorcy.

Rekorder (wątek zapisu):
- jeśli plik z szablonu istnieje, próbuj „ (2)”, „ (3)”… aż do wolnej nazwy (otwarcie z `create_new`);
- jeśli zapis zwraca ENOSPC lub inny błąd I/O, zamknij plik w stanie odtwarzalnym, ustaw Error („Disk full. Recording stopped at …”), pozostałe bloki działają;
- przy Stop: flush, finalizacja nagłówka/STREAMINFO/EOS, usunięcie `.arpart`, wpis `complete` do indeksu.

Odzyskiwanie (start aplikacji):
- dla każdego `.arpart` i wpisu `recording`: WAV – popraw rozmiary RIFF/data; FLAC – popraw STREAMINFO (liczba próbek z ramek, MD5 zero); Ogg Opus – obetnij do ostatniej pełnej strony; policz przebieg fali, jeśli brakuje; status `recovered`.

Uprawnienia:
- macOS mikrofon: `AVCaptureDevice::authorizationStatusForMediaType(audio)`; `NotDetermined` → zapytanie; `Denied` → Error z przyciskiem otwierającym `x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone`;
- macOS tap: brak API statusu zgody, więc heurystyka: jeśli przez 3 s IOProc daje same zera, a któryś proces źródła ma `kAudioProcessPropertyIsRunningOutput = 1`, ustaw Error („Audio recording permission required”) z przyciskiem do sekcji nagrywania ekranu i dźwięku systemu; dokładny URL potwierdzić w T13;
- macOS < 14.2: `capabilities()` zwraca `app_capture = false` z powodem, a biblioteka bloków wyłącza bloki;
- Windows: `E_ACCESSDENIED` przy otwarciu mikrofonu → Error z przyciskiem `ms-settings:privacy-microphone`.

Okna i cykl życia:
- zamknięcie okna sesji nie zatrzymuje silnika;
- macOS: zamknięcie ostatniego okna nie kończy aplikacji, kliknięcie w Dock otwiera okno listy sesji;
- Windows i Linux: zamknięcie okna listy sesji to żądanie wyjścia;
- żądanie wyjścia przy działających sesjach → dialog „N sessions are running. Stop them and quit?”; potwierdzenie zatrzymuje sesje i czeka na zamknięcie plików (limit 10 s, potem wyjście z wpisem w logu);
- usunięcie działającej sesji jest zablokowane.

Identyfikacja aplikacji:
- macOS: lista = aplikacje GUI (`NSWorkspace.runningApplications`) ∪ procesy z obiektami audio (`kAudioHardwarePropertyProcessObjectList`, nazwa z pliku wykonywalnego, gdy brak bundle); dopasowanie procesów pomocniczych po prefiksie bundle ID i po łańcuchu procesu nadrzędnego; nowy proces pomocniczy aktualizuje listę procesów tapa (`kAudioTapPropertyDescription`);
- Windows: lista = procesy z sesjami audio (`IAudioSessionManager2`) ∪ procesy z widocznymi oknami, grupowane po ścieżce exe; celem loopbacku jest proces główny grupy z `include_tree = true`;
- Linux: lista = węzły `Stream/Output/Audio` grupowane po `application.process.binary` (zapasowo `application.name`); łącza tworzone i usuwane dynamicznie przy zdarzeniach rejestru.

## Plan TDD

**Tryb TDD:** full dla `ar-graph`, `ar-dsp`, `ar-engine`, `ar-recorder`, `ar-library`, `tools/*` i logiki `crates/app`; limited dla wywołań API systemowych w `ar-capture`.
**Źródło polityki:** brak `.itsol.md`; ustalone w tym planie.

### RED

Każde zadanie zaczyna się od testu, który nie przechodzi z oczekiwanego powodu (brak funkcji, zła wartość). Pierwsze testy RED:
- `ar-analyze`: `continuity_detects_inserted_gap` (sinus z wyciętymi 10 ms ma 1 nieciągłość), `sync_measures_known_offset` (kliknięcia przesunięte o 23 ms → wynik 23 ± 0,5 ms);
- `ar-graph`: `rejects_cycle`, `rejects_connection_into_source`, `roundtrip_schema_v1`, test właściwości: dowolny graf zaakceptowany przez walidację jest acykliczny;
- `ar-dsp`: `volume_gain_is_exact`, `limiter_caps_plus6_to_minus1`, `eq_peak_gain_at_center_within_half_db`, `compressor_static_curve`, `bypass_toggle_has_no_discontinuity`, `denoise_reduces_noise_floor_by_10db` (na `testdata/speech_pink_noise.wav`);
- `ar-engine`: `offline_two_sources_with_300ppm_skew_drift_under_1ms_after_1h`, `source_dropout_gives_silence_and_resumes`, `recorder_frame_count_equals_elapsed_frames`, `parameter_change_mid_render_has_no_discontinuity`;
- `ar-recorder`: `wav_flac_opus_roundtrip`, `collision_appends_suffix`, `enospc_leaves_playable_file`, `recovery_repairs_truncated_wav_flac_ogg` (zapis w procesie potomnym przerwanym `std::process::abort`);
- `ar-library`: `missing_file_marked_missing`, `rename_changes_file_and_index`, `rename_conflict_errors`;
- `crates/app` (headless `gpui_kit::test`): `editor_rejects_cycle_with_message`, `structure_locked_while_running`, `closing_session_window_keeps_engine_running`.

Oczekiwany wynik RED: test kompiluje się po dodaniu sygnatury (`todo!()` albo pusta implementacja) i kończy się asercją z oczekiwanym komunikatem.

### GREEN

Minimalna implementacja dla każdego testu, uruchomienie `cargo test -p <crate> <test>`, potem `cargo test --workspace`.

### REFACTOR

Dopiero po GREEN: wydzielanie wspólnych typów, usuwanie duplikatów, `clippy`. Testy muszą pozostać zielone po każdym kroku.

### Wyjątek dla `ar-capture` i zastępcza weryfikacja

Wywołań Core Audio, WASAPI i PipeWire nie da się uruchomić w CI (brak zgód i urządzeń). Testy jednostkowe obejmują mapowanie procesów do aplikacji, konwersję formatów, maszynę stanów portów i obsługę zdarzeń na backendzie testowym. Prawdziwe przechwytywanie sprawdzają testy `#[ignore]` z cechą `integration` (odtwarzacz testowy jako źródło, analiza ciągłości wyniku), uruchamiane ręcznie na macOS 27, Windows 11 i Linux. Ryzyko rezydualne: regresje backendów wykrywane dopiero przy ręcznym uruchomieniu.

## Podział zadań

Każde zadanie kończy się `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings` i `cargo test --workspace`, oprócz weryfikacji wymienionej przy zadaniu. Commity wyłącznie po osobnej zgodzie użytkownika, jeden zweryfikowany wycinek na commit.

### Etap 1: rdzeń, edytor, urządzenia, WAV

### Zadanie T1: szkielet workspace i CI
**Cel:** kompilujący się pusty workspace z CI.
**Pliki:** `Cargo.toml`, `rust-toolchain.toml`, `rustfmt.toml`, `clippy.toml`, `deny.toml`, `.gitignore`, licencje, `README.md`, `CONTRIBUTING.md`, `NOTICE`, `.github/workflows/ci.yml`, puste crate'y z `lib.rs`.
**Wymagane skille:** `rust-implementation`, `security-supply-chain-review`, `itsol-current-tech-context`.
**Kroki:**
- [ ] `rustup update stable`, utworzenie workspace z crate'ami z tabeli plików.
- [ ] CI: macos-14, macos-15, windows-latest, ubuntu-24.04 (pakiety `libpipewire-0.3-dev`, `libasound2-dev`, `libxkbcommon-x11-dev`, `libwayland-dev`, `libvulkan-dev`, `ffmpeg`); kroki fmt, clippy, test, `cargo deny check licenses`.
- [ ] `deny.toml`: dozwolone MIT, Apache-2.0, BSD-2/3, ISC, Zlib, MPL-2.0, Unicode-3.0; zakaz GPL/LGPL/AGPL.
**Weryfikacja:** `cargo build --workspace` i `cargo test --workspace` lokalnie; uruchomienie CI po pushu wykonanym przez użytkownika albo za jego zgodą.
**Commit:** `build: scaffold cargo workspace and ci`

### Zadanie T2: narzędzia testowe
**Cel:** analiza nagrań i odtwarzacz sygnału testowego, na których opierają się kryteria akceptacji.
**Pliki:** `tools/analyze/**`, `tools/test-tone/**`, `tools/sample-usage/**`.
**Wymagane skille:** `itsol-tdd-workflow`, `rust-implementation`.
**Kroki:**
- [ ] RED/GREEN: `continuity` (estymacja fazy sinusa 1 kHz, próg odchyłki), `sync` (detekcja onsetów kliknięć w dwóch kanałach lub plikach), `rms` (RMS fragmentów poniżej progu bramki mowy).
- [ ] `ar-test-tone`: odtwarzanie przez cpal, opcja `--device`, sinus 1 kHz −12 dBFS i kliknięcia co 10 s.
- [ ] `ar-sample-usage --pid <pid> --out usage.csv`: CPU i RSS co 1 s (sysinfo).
**Weryfikacja:** `cargo test -p ar-analyze`; `cargo run -p ar-analyze -- continuity testdata/…` na plikach z wstrzykniętymi błędami.
**Commit:** `test(tools): add recording analysis and test tone tools`

### Zadanie T3: model grafu i schemat sesji
**Cel:** `ar-graph` z walidacją i JSON v1.
**Pliki:** `crates/graph/src/{lib.rs,model.rs,validate.rs,schema.rs,migrate.rs}`, `crates/graph/tests/*`.
**Wymagane skille:** `itsol-tdd-workflow`, `rust-implementation`.
**Kroki:**
- [ ] RED: testy reguł połączeń, cykli, round-trip, przyszłej wersji schematu, test właściwości.
- [ ] GREEN: typy `Session`, `Block`, `BlockKind`, `Params`, `Connection`, `validate_connection`, `Session::load/save`.
**Weryfikacja:** `cargo test -p ar-graph`.
**Commit:** `feat(graph): add session graph model and validation`

### Zadanie T4: podstawy DSP
**Cel:** `AudioBuf`, miks, wygładzanie, Volume, Meter, crossfade bypass, detekcja przesterowania.
**Pliki:** `crates/dsp/src/{buf.rs,smooth.rs,volume.rs,meter.rs,bypass.rs}`, testy.
**Wymagane skille:** `itsol-tdd-workflow`, `rust-implementation`.
**Kroki:**
- [ ] RED: dokładność wzmocnienia, wartości peak/RMS dla sinusa, brak nieciągłości przy przełączaniu (analizator z T2 jako dev-dependency).
- [ ] GREEN: implementacje bez alokacji w `process`; test `assert_no_alloc` (licznik alokatora w testach).
**Weryfikacja:** `cargo test -p ar-dsp`.
**Commit:** `feat(dsp): add volume, meter and bypass primitives`

### Zadanie T5: silnik sesji
**Cel:** kompilacja grafu, runtime, porty, kompensacja dryfu, wątek sesji, telemetria, renderer offline.
**Pliki:** `crates/engine/src/{clock.rs,compile.rs,runtime.rs,ports.rs,drift.rs,session.rs,telemetry.rs,offline.rs}`, testy.
**Wymagane skille:** `itsol-tdd-workflow`, `rust-implementation`, `itsol-current-tech-context` (rubato 5.x, audio_thread_priority).
**Kroki:**
- [ ] Spike: potwierdzić API zmiennego współczynnika w rubato 5.0.1 i działanie przy ±0,5%.
- [ ] RED: testy dryfu ±300 ppm z jitterem callbacków na symulowanej godzinie, zaniku źródła, liczby ramek rekordera, zmiany parametrów, nadrabiania opóźnionych wybudzeń.
- [ ] GREEN: `DriftCompensator` (rtrb + rubato + PI), `CompiledGraph`, `SessionEngine::start/stop`, `RealClock` (macOS/Linux `clock_nanosleep`/`thread::sleep` z absolutnym terminem, Windows waitable timer `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`), priorytet RT przez `audio_thread_priority`.
**Weryfikacja:** `cargo test -p ar-engine` (testy offline bez urządzeń, symulowana godzina w kilka sekund).
**Commit:** `feat(engine): add session engine with drift compensation`

### Zadanie T6: backend urządzeń
**Cel:** trait `CaptureBackend`, backend testowy, wejścia i wyjścia cpal z wyborem kanałów i odpytywaniem zmian.
**Pliki:** `crates/capture/src/{lib.rs,types.rs,fake.rs,devices.rs,events.rs}`.
**Wymagane skille:** `itsol-tdd-workflow`, `rust-implementation`.
**Kroki:**
- [ ] RED: mapowanie kanałów, konwersja I16/I24/F32 → f32, zdarzenia `DevicesChanged` na backendzie testowym, rozwiązywanie `"default"`.
- [ ] GREEN: implementacja; `capabilities()` dla Windows/Linux zwraca `app_capture = false` do etapów 5 i 6.
**Weryfikacja:** `cargo test -p ar-capture`; ręcznie `cargo test -p ar-capture --features integration -- --ignored input_roundtrip` na macOS.
**Commit:** `feat(capture): add device input and output via cpal`

### Zadanie T7: rekorder WAV, nazwy, dziennik, przebiegi
**Cel:** `ar-recorder` z WAV 16/24 bit, mono/stereo, szablonem nazw, kolizjami, `.arpart`, przebiegami i obsługą ENOSPC.
**Pliki:** `crates/recorder/src/{lib.rs,writer.rs,wav.rs,naming.rs,journal.rs,peaks.rs,thread.rs}`.
**Wymagane skille:** `itsol-tdd-workflow`, `rust-implementation`, `security-files-integrations-review`.
**Kroki:**
- [ ] RED: round-trip WAV, kolizje, sanityzacja nazw (znaki niedozwolone na każdym systemie), wstrzyknięty ENOSPC (wrapper `Write`), plik po abort odtwarzalny po naprawie.
- [ ] GREEN: wątek zapisu z dużym buforem (2 s), flush co 1 s z aktualizacją nagłówka.
**Weryfikacja:** `cargo test -p ar-recorder`; `ffprobe -v error -show_streams -of json` w teście CI.
**Commit:** `feat(recorder): add wav recorder with crash journal`

### Zadanie T8: szkielet aplikacji i sesji
**Cel:** aplikacja GPUI z oknem listy sesji, oknem sesji, paskiem bocznym, ustawieniami, magazynem sesji i logami.
**Pliki:** `crates/library/src/{sessions.rs,settings.rs,paths.rs}`, `crates/app/src/{main.rs,app_state.rs,windows/sessions.rs,windows/session.rs,sidebar/*.rs,settings.rs,logging.rs}`.
**Wymagane skille:** `itsol-tdd-workflow`, `ui-ux-workflow`, `ui-component-architecture`, `ui-view-states-forms`.
**Kroki:**
- [ ] RED (headless): tworzenie, zmiana nazwy, duplikowanie bez nagrań, usuwanie z potwierdzeniem, blokada usunięcia działającej sesji, zapis i odczyt ustawień.
- [ ] GREEN: `SessionStore` z autozapisem po 500 ms bezczynności i zapisem atomowym; motyw zgodny z systemem; `tracing` z `file-rotate` 5 × 10 MB.
**Weryfikacja:** `cargo test -p ar-library -p audio-recorder`; ręczne uruchomienie `cargo run -p audio-recorder`.
**Commit:** `feat(app): add session list and session window shell`

### Zadanie T9: edytor grafu
**Cel:** płótno z blokami, portami, połączeniami Béziera, przeciąganiem z biblioteki, przesuwaniem płótna, usuwaniem, komunikatami odrzuceń i blokadą w trakcie działania.
**Pliki:** `crates/app/src/editor/{mod.rs,canvas.rs,node.rs,wire.rs,hit_test.rs,library_panel.rs}`.
**Wymagane skille:** `itsol-tdd-workflow`, `ui-component-architecture`, `ui-accessibility-motion`, `ui-frontend-testing-qa`.
**Kroki:**
- [ ] RED: geometria (trafienie w port, próbkowanie krzywej przy zaznaczaniu połączenia), odrzucenia z komunikatem, Delete/Backspace/Esc, blokada podczas działania.
- [ ] GREEN: implementacja; stany bloków (Idle, Running, Waiting, Bypassed, Warning, Error) jako warianty stylu.
**Weryfikacja:** testy headless; ręczny przegląd edytora w jasnym i ciemnym motywie.
**Commit:** `feat(app): add block graph editor`

### Zadanie T10: uruchamianie sesji
**Cel:** Run/Stop, licznik, mierniki 30 Hz, stany bloków, sesje równoległe, semantyka zamykania okien i wyjścia.
**Pliki:** `crates/app/src/{runtime.rs,supervisor.rs,windows/session.rs}`, `crates/engine/src/supervisor.rs`.
**Wymagane skille:** `itsol-tdd-workflow`, `ui-performance-stability`, `rust-implementation`.
**Kroki:**
- [ ] RED: dwie sesje na backendzie testowym, zamknięcie okna nie zatrzymuje silnika, dialog wyjścia, zastąpienie portu po `AppStarted`/`DevicesChanged`.
- [ ] GREEN: nadzorca sesji, mapowanie bloków na porty, kanał zwrotny portów, ostrzeżenie o sprzężeniu (ścieżka Input Device → Output Device).
**Weryfikacja:** testy; ręcznie: sesja „Input Device → Volume → Peak/RMS → Output Device + Recorder (WAV)” na macOS, analiza ciągłości wyniku z `ar-test-tone` przez głośnik.
**Commit:** `feat(app): run sessions with live meters`

### Etap 2: przechwytywanie na macOS

### Zadanie T11: process taps
**Cel:** Application i System Audio na macOS.
**Pliki:** `crates/capture/src/macos/{mod.rs,processes.rs,apps.rs,tap.rs,aggregate.rs,listeners.rs}`.
**Wymagane skille:** `itsol-tdd-workflow`, `rust-implementation`, `rust-review`, `itsol-current-tech-context`.
**Kroki:**
- [ ] Spike: tap jednej aplikacji i globalny tap z wykluczeniem własnego procesu na macOS 27, w zbudowanym i podpisanym `.app`, z odtwarzaczem testowym; potwierdzenie, czy wystarcza podpis ad-hoc w trakcie rozwoju.
- [ ] RED: mapowanie procesów pomocniczych (prefiks bundle ID, proces nadrzędny) na danych testowych; maszyna stanów Waiting/Running/Error.
- [ ] GREEN: lista aplikacji z ikonami, tap + urządzenie agregujące + IOProc → `rtrb`, nasłuchy `kAudioHardwarePropertyProcessObjectList` i urządzeń, aktualizacja listy procesów tapa, sprzątanie w kolejności stop → IOProc → agregat → tap.
**Weryfikacja:** `cargo test -p ar-capture`; ręcznie `cargo test -p ar-capture --features integration -- --ignored macos_` (tap odtwarzacza testowego, analiza ciągłości 5 min; dwie sesje na tej samej aplikacji i mikrofonie).
**Commit:** `feat(capture): add macos process tap sources`

### Zadanie T12: uprawnienia macOS i wersja systemu
**Cel:** onboarding zgód, wykrywanie odmowy, przyciski do Ustawień, wyłączenie bloków poniżej 14.2.
**Pliki:** `crates/capture/src/macos/permissions.rs`, `crates/app/src/permissions.rs`.
**Wymagane skille:** `itsol-tdd-workflow`, `ui-view-states-forms`.
**Kroki:**
- [ ] RED: heurystyka zer przy `IsRunningOutput`, mapowanie statusów mikrofonu na stany bloku.
- [ ] GREEN: implementacja, ekran wyjaśnienia przed pierwszym użyciem, potwierdzenie URL sekcji Ustawień na macOS 27.
**Weryfikacja:** testy; ręcznie: odmowa, nadanie zgody, cofnięcie w trakcie (`tccutil reset All <bundle id>` między próbami).
**Commit:** `feat(app): add macos audio permission flow`

### Zadanie T13: pakiet i podpis macOS
**Cel:** `.app` w DMG z `Info.plist`, entitlements, podpisem Developer ID i opcjonalną notaryzacją.
**Pliki:** `crates/app/Cargo.toml` (`[package.metadata.packager]`), `crates/app/resources/*`, `.github/workflows/package.yml`.
**Wymagane skille:** `security-secrets-config-review`, `security-supply-chain-review`.
**Kroki:**
- [ ] Konfiguracja cargo-packager (app + dmg), hardened runtime, wpisy z sekcji „Przepływ danych i kontrakty”.
- [ ] Workflow: import certyfikatu z sekretów `APPLE_CERTIFICATE_P12`, `APPLE_CERTIFICATE_PASSWORD`; notaryzacja `xcrun notarytool` z `APPLE_ID`, `APPLE_TEAM_ID`, `APPLE_APP_PASSWORD` tylko przy ręcznym `workflow_dispatch` z `notarize: true`; sekrety maskowane, brak `set -x`.
**Weryfikacja:** lokalnie `cargo packager --release -p audio-recorder` i `codesign --verify --deep --strict`; `spctl --assess` po notaryzacji wykonanej za zgodą użytkownika.
**Commit:** `build(macos): add signed dmg packaging`

### Etap 3: przetwarzanie

### Zadanie T14: Limiter, Compressor, EQ
**Cel:** trzy bloki DSP z parametrami z planu biznesowego.
**Pliki:** `crates/dsp/src/{limiter.rs,compressor.rs,eq5.rs}`.
**Wymagane skille:** `itsol-tdd-workflow`, `rust-implementation`.
**Kroki:**
- [ ] RED: sufit limitera (+6 dBFS → ≤ −1 dBFS z lookahead 1,5 ms), krzywa statyczna kompresora, odpowiedź EQ w punktach środkowych, brak nieciągłości przy zmianie parametrów.
- [ ] GREEN: limiter z lookahead, kompresor feed-forward z detektorem RMS, 5 biquadów (`biquad`).
**Weryfikacja:** `cargo test -p ar-dsp`.
**Commit:** `feat(dsp): add limiter, compressor and eq`

### Zadanie T15: Speech Denoise
**Cel:** blok RNNoise z regulacją siły, per kanał, adapter 240 → 480 próbek.
**Pliki:** `crates/dsp/src/denoise.rs`, `testdata/speech_pink_noise.wav`, `testdata/README.md`.
**Wymagane skille:** `itsol-tdd-workflow`, `rust-implementation`.
**Kroki:**
- [ ] Przygotowanie pliku testowego (fragment LibriVox w domenie publicznej + szum różowy −30 dBFS), źródło w `testdata/README.md`.
- [ ] RED: spadek RMS fragmentów bez mowy ≥ 10 dB przy 100%, identyczność przy 0%.
- [ ] GREEN: `nnnoiseless::DenoiseState` na kanał, skalowanie do zakresu i16 wymaganego przez RNNoise, miks wet/dry.
**Weryfikacja:** `cargo test -p ar-dsp denoise`.
**Commit:** `feat(dsp): add speech denoise block`

### Zadanie T16: inspektor bloków
**Cel:** formularze parametrów w zakładce Info, przełączniki On/Off, wskaźnik przesterowania, ostrzeżenia.
**Pliki:** `crates/app/src/inspector/*.rs`.
**Wymagane skille:** `ui-view-states-forms`, `ui-accessibility-motion`, `ui-frontend-testing-qa`.
**Kroki:**
- [ ] RED (headless): zmiana suwaka aktualizuje atomik parametru i plik sesji; zmiany parametrów dozwolone w trakcie działania.
- [ ] GREEN: suwaki i przełączniki gpui-kit, wybór urządzeń i aplikacji, wybór kanałów, format rekordera.
**Weryfikacja:** testy headless; ręcznie zmiana parametrów w trakcie nagrania i analiza ciągłości.
**Commit:** `feat(app): add block inspector controls`

### Etap 4: formaty i lista nagrań

### Zadanie T17: FLAC
**Cel:** strumieniowy zapis FLAC 16/24 bit z naprawą STREAMINFO.
**Pliki:** `crates/recorder/src/flac.rs`.
**Wymagane skille:** `itsol-tdd-workflow`, `itsol-current-tech-context`.
**Kroki:**
- [ ] Spike: kodowanie ramka po ramce przez `encode_fixed_size_frame` i zapis STREAMINFO z liczbą próbek 0 (nieznana) z późniejszą poprawką; jeśli flacenc tego nie pozwala, przejście na `libflac-sys` (BSD-3) z decyzją zapisaną w planie.
- [ ] RED/GREEN: round-trip przez symphonia, plik po abort odtwarzalny.
**Weryfikacja:** `cargo test -p ar-recorder flac`; `ffprobe`.
**Commit:** `feat(recorder): add flac encoding`

### Zadanie T18: Ogg Opus
**Cel:** zapis Ogg Opus 16–256 kbit/s, mono/stereo, strony co 1 s.
**Pliki:** `crates/recorder/src/opus.rs`.
**Wymagane skille:** `itsol-tdd-workflow`.
**Kroki:**
- [ ] RED/GREEN: OpusHead/OpusTags, ramki 20 ms, granule position, dekodowanie przez `opus` + `ogg`, obcięcie do ostatniej pełnej strony po abort.
**Weryfikacja:** `cargo test -p ar-recorder opus`; `ffprobe` (kodek, kanały, bitrate).
**Commit:** `feat(recorder): add ogg opus encoding`

### Zadanie T19: odzyskiwanie przy starcie
**Cel:** skan `.arpart` i wpisów `recording`, naprawa trzech formatów, status `recovered`.
**Pliki:** `crates/recorder/src/recover.rs`, `crates/library/src/recordings.rs`, `crates/app/src/main.rs`.
**Wymagane skille:** `itsol-tdd-workflow`, `security-files-integrations-review`.
**Kroki:**
- [ ] RED: proces potomny nagrywa i kończy się `abort`, test sprawdza naprawę każdego formatu i wpis w indeksie.
- [ ] GREEN: implementacja.
**Weryfikacja:** `cargo test -p ar-recorder recover`; ręcznie `kill -9` na aplikacji w trakcie nagrania.
**Commit:** `feat(recorder): recover interrupted recordings`

### Zadanie T20: lista nagrań i odtwarzacz
**Cel:** zakładka Recordings z przebiegami, odtwarzaniem, przewijaniem, zmianą nazwy, koszem, „Missing”.
**Pliki:** `crates/library/src/{recordings.rs,trash.rs}`, `crates/app/src/recordings/{list.rs,waveform.rs,player.rs}`.
**Wymagane skille:** `itsol-tdd-workflow`, `ui-view-states-forms`, `ui-performance-stability`, `security-files-integrations-review`.
**Kroki:**
- [ ] RED: indeks, „Missing”, zmiana nazwy z konfliktem, kosz przez trait z atrapą w testach.
- [ ] GREEN: `LibraryService` w osobnym wątku, odtwarzacz (symphonia dla WAV/FLAC, `opus` + `ogg` dla Opus, wyjście cpal), przebieg fali na canvasie z `peaks/*.bin`, lista wirtualna gpui-kit.
**Weryfikacja:** testy; ręcznie odtwarzanie, przewijanie, zmiana nazwy i kosz na macOS.
**Commit:** `feat(app): add recordings list with playback`

### Zadanie T21: wydajność i długi test
**Cel:** potwierdzenie budżetu CPU i pamięci oraz 60-minutowej ciągłości i synchronizacji.
**Pliki:** poprawki wynikające z pomiarów (zakres ustalany po pomiarze), `tools/sample-usage`.
**Wymagane skille:** `rust-debugging`, `ui-performance-stability`.
**Kroki:**
- [ ] Sesja z kryterium wydajności przez 3 godziny z `ar-sample-usage`; 60-minutowa sesja z `ar-test-tone` przez głośnik i mikrofon, analiza `continuity` i `sync`.
- [ ] Poprawki, jeśli kryterium nie jest spełnione, z testem odtwarzającym problem.
**Weryfikacja:** CSV z pomiarami i raporty `ar-analyze` dołączone do raportu QA.
**Commit:** `perf(engine): …` tylko jeśli są zmiany kodu

### Etap 5: Windows

### Zadanie T22: przechwytywanie na Windows
**Cel:** Application (include tree) i System Audio (exclude własnego PID), lista aplikacji z ikonami, zdarzenia startu i końca procesów, błąd prywatności mikrofonu.
**Pliki:** `crates/capture/src/windows/{mod.rs,apps.rs,loopback.rs,privacy.rs}`.
**Wymagane skille:** `itsol-tdd-workflow`, `rust-implementation`, `itsol-current-tech-context`.
**Kroki:**
- [ ] Spike na fizycznej maszynie Windows 11: `new_application_loopback_client` dla odtwarzacza testowego i Chrome, oraz wariant exclude.
- [ ] RED: grupowanie procesów po exe i wybór procesu głównego na danych testowych.
- [ ] GREEN: implementacja, odpytywanie procesów co 1 s, `E_ACCESSDENIED` → błąd z `ms-settings:privacy-microphone`.
**Weryfikacja:** CI (kompilacja i testy jednostkowe); ręcznie `cargo test -p ar-capture --features integration -- --ignored windows_` i kryteria Windows z planu biznesowego.
**Commit:** `feat(capture): add windows process loopback sources`

### Zadanie T23: pakiet Windows
**Cel:** instalator NSIS przez cargo-packager (bez podpisu kodu).
**Pliki:** `crates/app/Cargo.toml`, `.github/workflows/package.yml`.
**Wymagane skille:** `security-supply-chain-review`.
**Kroki:**
- [ ] Konfiguracja, artefakt w CI, test instalacji na czystym koncie.
**Weryfikacja:** instalacja i uruchomienie na Windows 11.
**Commit:** `build(windows): add installer packaging`

### Etap 6: Linux

### Zadanie T24: przechwytywanie na Linux
**Cel:** Application i System Audio przez PipeWire z dynamicznymi łączami.
**Pliki:** `crates/capture/src/linux/{mod.rs,registry.rs,stream.rs,links.rs,service.rs}`.
**Wymagane skille:** `itsol-tdd-workflow`, `rust-implementation`, `itsol-current-tech-context`.
**Kroki:**
- [ ] Spike na fizycznej maszynie: strumień z `node.autoconnect=false`, łącza z portów odtwarzacza testowego, wykluczenie własnych węzłów.
- [ ] RED: grupowanie węzłów po `application.process.binary`, reakcja na pojawienie się i zniknięcie węzłów na danych testowych.
- [ ] GREEN: wątek usługi PipeWire (MainLoop nie jest `Send`) z kanałem komend, strumienie per sesja.
**Weryfikacja:** CI; ręcznie `cargo test -p ar-capture --features integration -- --ignored linux_` w sesji Wayland i X11 oraz kryteria Linux z planu biznesowego.
**Commit:** `feat(capture): add pipewire application sources`

### Zadanie T25: pakiety Linux
**Cel:** AppImage i deb przez cargo-packager.
**Pliki:** `crates/app/Cargo.toml`, `.github/workflows/package.yml`.
**Wymagane skille:** `security-supply-chain-review`.
**Kroki:**
- [ ] Konfiguracja, artefakty w CI, test instalacji na Ubuntu 24.04 i Fedorze 40+.
**Weryfikacja:** uruchomienie z AppImage i z pakietu deb.
**Commit:** `build(linux): add appimage and deb packaging`

### Zakończenie

### Zadanie T26: dokumentacja i przekazanie QA
**Cel:** README (instalacja, uprawnienia, zgoda na nagrywanie, budowanie), CONTRIBUTING, raport QA z dowodami dla każdego kryterium.
**Pliki:** `README.md`, `CONTRIBUTING.md`, `docs/qa/2026-…-mvp.md`.
**Wymagane skille:** `itsol-qa-handoff`, `itsol-self-review`.
**Kroki:**
- [ ] Macierz kryteriów akceptacji z dowodem (log testu, CSV, raport `ar-analyze`, `ffprobe`) albo statusem niezweryfikowanym.
**Weryfikacja:** każde kryterium pierwszego wydania ma dowód.
**Commit:** `docs: add readme and mvp qa report`

## Plan subagentów

**Limit współbieżności:** 1 (inline) w obecnej polityce. Obie tożsamości subagentów są zużyte na research i są ponownie używane do review planów, więc nie ma miejsca na subagentów implementacyjnych ani na niezależne review wycinków wymagane przez `stop_after: implementation-reviewed`.

Rekomendacja: implementacja inline przez agenta głównego, bo etapy 1–4 są silnie sekwencyjne i dzielą kontrakty (`ar-graph`, `ar-engine`, `ar-capture`), a każdy z nich ma jednego właściciela semantycznego. Niezależne review każdego etapu (`rust-review` dla rdzenia, `ui-code-review` dla UI) wymaga podniesienia `max_subagents` do co najmniej 3 i `max_review_rounds` do 2 na etap, albo wyboru polityki `custom`. Etapy 5 i 6 mają rozłączne zakresy zapisu (`crates/capture/src/windows/**`, `crates/capture/src/linux/**`) i mogłyby iść równolegle, ale wymagają uruchomienia na fizycznych maszynach użytkownika, więc agent przygotowuje kod i testy, a ręczne testy integracyjne wykonuje użytkownik albo agent na tych maszynach.

Przy włączeniu subagentów obowiązuje kontrakt `itsol-subagent-workflow`: pakiet zadania z siedmioma polami trybu, polityką wykonania, zakresem zapisu, zakazanym zakresem, wymaganymi skillami, RED/GREEN, dowodami i warunkami stopu; jeden pisarz na plik i na kontrakt (`ar-engine::ports`, `ar-capture::CaptureBackend`, schemat sesji); walidacja każdej odpowiedzi; zachowanie statusów `partial`, `blocked`, `failed`.

## Plan weryfikacji

- Testy jednostkowe i właściwości: `cargo test --workspace` (lokalnie i w CI na macos-14, macos-15, windows-latest, ubuntu-24.04).
- Lint i format: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`.
- Licencje zależności: `cargo deny check licenses`.
- Integracja z systemem: `cargo test -p ar-capture --features integration -- --ignored` ręcznie na macOS 27, Windows 11, Linux (Wayland i X11).
- Formaty: `ffprobe -v error -show_streams -of json` w testach `ar-recorder` w CI.
- Kryteria akceptacji: scenariusze z planu biznesowego z `ar-test-tone`, `ar-analyze`, `ar-sample-usage`, pętlą kablową dla opóźnienia i VLC.
- UI: testy headless `gpui_kit::test` + ręczny przegląd w obu motywach i przy minimalnym rozmiarze okna 900 × 600.
- Pakiety: `codesign --verify --deep --strict`, `spctl --assess` (po notaryzacji za zgodą), instalacja na czystych kontach.
- Samodzielny przegląd diffu na koniec każdego etapu (`itsol-self-review`).

## Wdrożenie i wycofanie

Aplikacja desktopowa bez serwera i bez migracji danych zewnętrznych. Wersjonowanie semver od 0.1.0. Wydania budowane w CI jako artefakty; publikacja i notaryzacja tylko po decyzji użytkownika. Wycofanie: instalacja poprzedniego artefaktu. Zgodność danych: pliki sesji i indeks mają `schema_version`, nowsza aplikacja migruje starsze pliki przy odczycie i zapisuje nową wersję dopiero po pierwszej zmianie, a starsza aplikacja odmawia otwarcia nowszych plików z komunikatem zamiast ich nadpisywać. Monitorowanie: lokalny log z rotacją, brak telemetrii.

## Ryzyka i środki zaradcze

- API `gpui-pre`/gpui-kit przed 1.0: przypięcie dokładnych wersji w `Cargo.lock`, aktualizacje jako osobne zadania, logika UI oddzielona od widoków i testowana headless.
- Zgody TCC i heurystyka odmowy: spike T11 na podpisanym `.app` przed resztą etapu 2; jeśli heurystyka daje fałszywe alarmy, komunikat przechodzi w ostrzeżenie zamiast błędu.
- Dryf zegarów: testy offline z ±300 ppm i jitterem przed podłączeniem prawdziwych urządzeń; 60-minutowy test akustyczny w T21.
- Real-time safety: test alokatora w testach DSP i silnika, brak blokad w callbackach, kanał zwrotny portów, review `rust-review`.
- flacenc bez API strumieniowego: spike T17 z gotowym zapasem `libflac-sys`.
- rubato 5.x z innym API niż wcześniejsze wersje: spike na początku T5.
- Windows timer 15,6 ms: waitable timer wysokiej rozdzielczości; test jitteru wybudzeń na fizycznej maszynie w T22.
- PipeWire przed 1.0 i wątek MainLoop: osobny wątek usługi, spike T24.
- Wiele sesji otwierających to samo urządzenie lub tę samą aplikację: testy w T11, T22 i T24; jeśli system tego nie pozwala, wspólny hub przechwytywania z rozgałęzieniem do sesji jako zmiana w `ar-capture` bez zmiany kontraktu silnika.
- Licencje: `cargo deny` blokuje GPL/LGPL; libopus i nnnoiseless na licencji BSD; symphonia MPL-2.0 (plikowe copyleft, bez modyfikacji źródeł).
- Brak dostępu agenta do fizycznych maszyn Windows/Linux: kod i testy przygotowane z CI, testy integracyjne uruchamia użytkownik według instrukcji w raporcie QA.

## Pytania otwarte

- Tryb wykonania i limity polityki: inline w obecnej polityce `standard` (bez niezależnego review etapów) albo podniesienie limitów dla review subagentów. Decyzja przy zatwierdzaniu planu.
- Nazwa aplikacji (z planu biznesowego): wpływa na nazwę pakietu `audio-recorder`, bundle ID (roboczo `dev.audio-recorder.app`) i katalogi danych. Do ustalenia przed T13.
