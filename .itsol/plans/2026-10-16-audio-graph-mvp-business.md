# Audio graph recorder (MVP) – plan biznesowy

**Status:** Approved
**Workflow Mode:** governed
**Mode Source:** fallback-default
**Decision Authority:** user
**Scope:** current-task
**Artifact State:** approved
**Execution Mode:** pending
**Protected Constraints:** upublicznienie repozytorium, publikacja wydań i wysyłka do notaryzacji Apple tylko po wyraźnej decyzji użytkownika; certyfikaty i dane logowania Apple dostarcza użytkownik jako sekrety CI, nigdy w repozytorium; aplikacja w MVP nie nawiązuje żadnych połączeń sieciowych
**Execution Policy:** preset standard (źródło: agent-default); model balanced, reasoning medium (kontrola: advisory); max_subagents 2 (oba wykorzystane na research, ten sam recenzent ponownie użyty do Rubber Duck Review), max_parallel 2, max_review_rounds 1 (pełny raport wykonany, pozostała jedna weryfikacja poprawek); stop_after: implementation-reviewed; budget_escalation: ask
**Done When:** plan zatwierdzony przez użytkownika; po implementacji pierwsze wydanie jest gotowe, gdy kryteria z grup „macOS”, „Edytor, sesje i lista nagrań” oraz „CI” są zweryfikowane z dowodami (wyniki testów, skryptów analizy nagrań, raporty `ffprobe`, pomiary); kryteria z grupy „Windows 11 i Linux” obowiązują dla etapów 5 i 6 i blokują tylko wydanie, które je zawiera
**Authorization:** Approved by user on 2026-10-16 (explicit reply: "zatwierdzam")
**Created:** 2026-10-16
**Related request:** aplikacja typu Audio Hijack: przechwytywanie dźwięku wybranych aplikacji, całego systemu i wejść, bloki z filtrami, nagrywanie; open source; Rust + GPUI (gpui-kit); macOS, Windows, Linux
**Technical Plan:** brak (powstanie po zatwierdzeniu tego pliku)

## Cel

Desktopowa aplikacja open source w Rust z interfejsem GPUI (gpui-kit) na macOS, Windows i Linux. Użytkownik buduje sesję jako graf bloków: źródła (aplikacja, cały system, urządzenie wejściowe), przetwarzanie (głośność, limiter, kompresor, EQ, odszumianie mowy, mierniki) i wyjścia (rekorder do pliku, odsłuch na urządzeniu). Kilka sesji może działać jednocześnie. Przechwytywanie aplikacji i systemu powstaje kolejno na macOS, Windows i Linux. Jeśli zabraknie czasu, pierwsze wydanie obejmuje tylko macOS, a Windows i Linux trafiają do kolejnego. Wyjścia sieciowe (HTTP, WebSocket, streaming radiowy) są poza pierwszym wydaniem.

## Obecne zachowanie

Repozytorium jest puste (brak commitów). Żadna funkcjonalność nie istnieje.

## Docelowe zachowanie

1. W oknie głównym użytkownik widzi listę sesji. Tworzy nazwaną sesję (np. „Spotkania – Slack + Meet”), która otwiera się we własnym oknie.
2. Przeciąga bloki z biblioteki na płótno i łączy je, przeciągając połączenie z wyjścia jednego bloku do wejścia drugiego. Jedno wyjście może zasilać kilka bloków. Kilka połączeń wchodzących do bloku jest sumowanych.
3. Przyciskiem Run uruchamia sesję. Licznik czasu rośnie, mierniki pokazują poziomy, połączenia sygnalizują przepływ dźwięku. Stop kończy sesję, a pliki z rekorderów trafiają na listę nagrań sesji.
4. W trakcie działania może zmieniać parametry bloków i włączać lub wyłączać efekty. Zmiany struktury grafu są możliwe tylko po zatrzymaniu sesji.
5. Kilka sesji działa równolegle, każda z własnym Run/Stop i licznikiem.
6. Nagrania z listy można odsłuchać, przewinąć, pokazać w menedżerze plików, zmienić im nazwę i usunąć do kosza.

## Użytkownicy i role

Docelowo osoby nagrywające spotkania online, podcasty i rozmowy oraz osoby obrabiające dźwięk z aplikacji na żywo. Jeden lokalny użytkownik komputera. Brak kont, logowania, ról i współdzielenia. Sesje i nagrania należą do użytkownika i zostają na jego dysku. Odpowiedzialność za zgodę rozmówców na nagrywanie spoczywa na użytkowniku. README to opisze, aplikacja nie wymusza zgody. Decyzje produktowe podejmuje właściciel projektu (użytkownik zlecający).

## Zakres

### Wspierane platformy

- macOS 14.2 i nowsze, tylko Apple Silicon. Buildy podpisane Developer ID i notaryzowane.
- Windows 11 x64. Wersja Windows 10 i ARM64 bez gwarancji.
- Linux z PipeWire (np. Ubuntu 24.04+, Fedora 40+), Wayland i X11. Systemy tylko z PulseAudio bez PipeWire nie są wspierane.

### W zakresie

Źródła:
- Application: wybór uruchomionej aplikacji z listy (nazwa i ikona). Przechwytuje dźwięk wszystkich procesów tej aplikacji, w tym procesów pomocniczych (renderery Chromium, Electron). Jeden blok to jedna aplikacja. Oryginalny dźwięk aplikacji gra dalej normalnie. Na macOS przez Core Audio process taps, na Windows przez WASAPI process loopback, na Linux przez strumienie PipeWire.
- System Audio: cały dźwięk systemu z wyłączeniem dźwięku samej aplikacji (żeby odsłuch z dowolnej sesji nie tworzył pętli).
- Input Device: wybrane urządzenie wejściowe albo „Default System Input”, które podąża za zmianą domyślnego urządzenia w systemie. Wybór kanałów dla urządzeń wielokanałowych (para stereo albo jeden kanał jako mono).

Przetwarzanie (każdy blok ma przełącznik On/Off; Off przepuszcza sygnał bez zmian):
- Volume: wzmocnienie od −60 dB do +24 dB i wyciszenie.
- Peak/RMS: miernik szczytowy i RMS na każdy kanał, bez zmiany sygnału.
- Limiter: próg, czas zwolnienia, sufit wyjścia.
- Compressor: próg, ratio, atak, zwolnienie, wzmocnienie po kompresji.
- EQ: 5 pasm (low shelf, trzy pasma peak, high shelf) z regulacją częstotliwości, wzmocnienia i Q.
- Speech Denoise: odszumianie mowy (RNNoise) z regulacją siły od 0 do 100% (proporcja sygnału przetworzonego do oryginalnego).

Wyjścia:
- Output Device: odsłuch na wybranym urządzeniu albo „Default System Output”.
- Recorder: zapis miksu wszystkiego, co wchodzi do bloku. Formaty: WAV 16 lub 24 bit, FLAC 16 lub 24 bit, Opus w Ogg (16–256 kbit/s, domyślnie 96 kbit/s stereo i 48 kbit/s mono). 48 kHz, stereo lub mono. Szablon nazwy pliku z nazwą sesji, datą i godziną (domyślnie „<sesja> YYYYMMDD HHMM”). Folder docelowy per blok, z domyślnym w ustawieniach.

Sesje, okna i ustawienia:
- Okno główne z listą sesji: tworzenie, otwieranie, zmiana nazwy, duplikowanie, usuwanie z potwierdzeniem. Przy każdej sesji widać, czy działa.
- Każda sesja w osobnym oknie z płótnem, paskiem sterowania (Run/Stop, licznik, stan) i paskiem bocznym z zakładkami Blocks (biblioteka), Recordings (nagrania sesji) i Info (parametry, stan i ostatni błąd zaznaczonego bloku).
- Graf, pozycje bloków i parametry zapisują się automatycznie.
- Ustawienia: domyślny folder nagrań, domyślny format, motyw (jasny, ciemny, zgodny z systemem).
- Uprawnienia: na macOS przed pierwszym użyciem Application lub System Audio aplikacja wyjaśnia potrzebę zgody i wywołuje systemowe okno zgody. Tak samo dla mikrofonu na macOS i Windows.

Lista nagrań:
- Nazwa, data, czas trwania, format, miniatura przebiegu fali.
- Odtwarzanie, pauza i przewijanie kliknięciem w przebieg fali.
- Pokazanie pliku w Finderze, Explorerze albo menedżerze plików.
- Zmiana nazwy (zmienia nazwę pliku na dysku).
- Usunięcie do kosza systemowego z potwierdzeniem.
- Oznaczenia „Missing” (plik usunięty lub przeniesiony poza aplikacją) i „Recovered” (plik odzyskany po awarii).

Projekt open source:
- Licencja MIT OR Apache-2.0, README (instalacja, uprawnienia, uwaga o zgodzie na nagrywanie), CONTRIBUTING.
- CI budujące i testujące na macOS (runnery macOS 14 i 15), Windows 11 i Linux.
- Pakiety: macOS `.app` w DMG (podpisany i notaryzowany), Windows i Linux w formatach ustalonych w planie technicznym. Publikacja tylko po decyzji użytkownika.

### Kolejność dostarczania

1. Rdzeń audio, edytor grafu, Input Device, Output Device, Volume, Peak/RMS, Recorder (WAV), zapis sesji, wiele sesji równolegle, CI na trzech systemach.
2. macOS: Application i System Audio, obsługa uprawnień, pipeline podpisu i notaryzacji w CI. Pipeline jest zbudowany i przetestowany podpisem, a faktyczna wysyłka do notaryzacji Apple odbywa się dopiero po wyraźnej zgodzie użytkownika.
3. Limiter, Compressor, EQ, Speech Denoise.
4. FLAC, Opus, lista nagrań z przebiegami fali i odtwarzaniem, odzyskiwanie po awarii.
5. Windows: Application i System Audio, pakiet.
6. Linux: Application i System Audio, pakiet.

Jeśli zabraknie czasu, etapy 5 i 6 przechodzą do kolejnego wydania. Wtedy pierwsze wydanie obejmuje tylko macOS, a Windows i Linux pozostają w CI.

### Poza zakresem

- Wszystkie wyjścia sieciowe: WebSocket, HTTP chunked POST, upload pliku po nagraniu, Icecast, Shoutcast, HLS.
- Wyciszanie oryginalnego dźwięku przechwytywanej aplikacji.
- Harmonogram (Schedule) i skrypty (Scripting).
- Hostowanie wtyczek (Audio Units, CLAP, VST3) i efekty Apple.
- Odszumianie inne niż RNNoise (np. DeepFilterNet).
- Formaty MP3 i AAC.
- Wielościeżkowy zapis w jednym pliku (osobne ścieżki to osobne bloki Recorder).
- Edycja nagrań, automatyczne dzielenie plików po czasie lub rozmiarze, tagi.
- Zmiany struktury grafu w trakcie działania sesji, cofanie i ponawianie zmian w edytorze.
- Automatyczne aktualizacje, Mac App Store, Microsoft Store, Flatpak, Snap, podpisywanie kodu na Windows.
- Komputery Mac z procesorem Intel.
- Tłumaczenia UI (MVP tylko po angielsku).

## Reguły biznesowe

Graf:
- Bloki źródłowe mają tylko wyjście. Output Device i Recorder mają tylko wejście. Bloki przetwarzania mają jedno i drugie.
- Nie można utworzyć cyklu, połączyć bloku z samym sobą, połączyć czegokolwiek z wejściem źródła ani dodać drugiego identycznego połączenia. Odrzucenie pokazuje komunikat.
- Sesja bez bloku wyjściowego może zostać uruchomiona (np. do podglądu mierników).
- Recorder bez połączenia wejściowego ma ostrzeżenie „No input connected” i po uruchomieniu sesji nie tworzy pliku.

Miks i kanały:
- Wszystkie połączenia przenoszą stereo 48 kHz. Źródła mono trafiają do obu kanałów. Źródła o innej częstotliwości są przeliczane na 48 kHz.
- Sumowanie wejść nie ma automatycznego ogranicznika. Peak/RMS i Recorder pokazują wskaźnik przesterowania, gdy sygnał przekracza 0 dBFS. W plikach WAV i FLAC próbki ponad 0 dBFS są obcinane. Użytkownik może dodać Limiter.
- Recorder w trybie mono zapisuje średnią kanałów L i R.
- Speech Denoise przetwarza każdy kanał osobno.

Sesje równoległe:
- Ta sama aplikacja, urządzenie wejściowe lub wyjściowe może być użyta w kilku sesjach jednocześnie. Każda sesja dostaje pełny sygnał.
- Zamknięcie okna działającej sesji nie zatrzymuje jej. Sesja działa dalej, a lista sesji pokazuje ją jako działającą.
- Wyjście z aplikacji przy działających sesjach pyta: „N sessions are running. Stop them and quit?”. Potwierdzenie zatrzymuje sesje i poprawnie zamyka pliki.

Uruchamianie i błędy:
- Błąd jednego bloku nie zatrzymuje sesji. Blok w błędzie przekazuje ciszę, ma czerwony znacznik, a opis jest w Info.
- Jeśli wybrana aplikacja nie działa przy starcie albo zostanie zamknięta w trakcie, blok przechodzi w stan „Waiting for <app>” i przekazuje ciszę. Przechwytywanie wraca automatycznie po ponownym uruchomieniu aplikacji.
- Odłączenie urządzenia daje stan błędu i ciszę. Po ponownym podłączeniu tego samego urządzenia blok wznawia pracę bez restartu sesji.
- Recorder z podłączonym wejściem zapisuje ciszę, gdy źródło milczy, czeka albo jest w błędzie, więc czas pliku odpowiada czasowi działania rekordera.
- Źródła z różnych urządzeń pozostają zsynchronizowane przez całą sesję (kompensacja dryfu zegarów).
- Brak miejsca na dysku zatrzymuje dany rekorder z błędem. Zapisana część pliku pozostaje poprawna i odtwarzalna. Pozostałe bloki sesji działają dalej.
- Stop zamyka wszystkie pliki poprawnie. Po awarii aplikacji niedokończone pliki WAV, FLAC i Ogg Opus są naprawiane przy następnym starcie (do ostatniej zapisanej sekundy) i trafiają na listę z oznaczeniem „Recovered”.
- Jeśli plik o nazwie z szablonu już istnieje, rekorder dopisuje „ (2)”, „ (3)” i tak dalej. Istniejący plik nigdy nie jest nadpisywany.

Odsłuch:
- Gdy ścieżka z Input Device prowadzi do Output Device, blok Output Device pokazuje ostrzeżenie „Monitoring a microphone through speakers can cause feedback. Use headphones.”.

Źródła:
- System Audio zawiera też dźwięk aplikacji użytych w blokach Application. Aplikacja nie usuwa takich duplikatów.

Uprawnienia:
- macOS: brak zgody na nagrywanie dźwięku systemu lub mikrofonu daje błąd bloku z instrukcją i przyciskiem otwierającym odpowiednią sekcję Ustawień systemowych.
- Windows: wyłączony dostęp do mikrofonu w ustawieniach prywatności daje błąd bloku Input Device z przyciskiem otwierającym te ustawienia.
- Na macOS starszym niż 14.2 bloki Application i System Audio są wyłączone z opisem wymaganej wersji.

Parametry i usuwanie:
- Zmiana parametru lub przełącznika On/Off w trakcie działania działa od razu, bez przerwy w nagraniu i bez trzasków.
- Usunięcie sesji albo nagrania zawsze wymaga potwierdzenia. Usunięcie działającej sesji nie jest możliwe, najpierw trzeba ją zatrzymać. Usunięcie bloku lub połączenia (tylko po zatrzymaniu) nie wymaga potwierdzenia.
- Duplikat sesji kopiuje graf i parametry, ale nie kopiuje nagrań.
- Usunięcie sesji nie usuwa plików nagrań z dysku, usuwa tylko ich wpisy z listy. Okno potwierdzenia podaje folder, w którym zostają pliki. Później są dostępne tylko przez menedżer plików (zamierzone zachowanie w MVP, bez widoku „wszystkie nagrania”).

## Kryteria akceptacji

Metody pomiaru użyte niżej:
- Sygnał testowy: odtwarzacz testowy (osobny program dołączony do repozytorium) odtwarza z pliku sinus 1 kHz z krótkimi kliknięciami co 10 s. Przechwytujemy go blokiem Application.
- Analiza ciągłości: skrypt w repozytorium szuka w nagraniu nieciągłości fazy i amplitudy sinusa. Wynik zero oznacza brak przerw i trzasków.
- Analiza synchronizacji: odtwarzacz testowy gra jednocześnie przez głośnik, a mikrofon nagrywa kliknięcia akustycznie. Skrypt porównuje położenie kliknięć w obu źródłach na początku i końcu nagrania.
- Pomiar CPU i pamięci: build release, Mac z Apple M1 lub nowszym, próbkowanie procesu co 1 s (`top` albo skrypt w repozytorium) przez cały test. CPU to średnia z pierwszych 10 minut, gdzie 15% oznacza 15% jednego rdzenia. Przyrost pamięci to różnica między 5. minutą a końcem 3. godziny.

macOS:
- [ ] Sesja „odtwarzacz testowy (Application) + mikrofon → Limiter → Recorder (FLAC)” nagrywa 60 minut. Analiza ciągłości daje zero nieciągłości. Czas pliku zgadza się z licznikiem z dokładnością do 1 s.
- [ ] W tym samym nagraniu przesunięcie kliknięć między mikrofonem a aplikacją zmienia się od początku do końca o mniej niż 50 ms.
- [ ] Blok Application przechwytuje dźwięk z procesów pomocniczych: dźwięk z karty Chrome i z Slacka (połączenie testowe) trafia do nagrania.
- [ ] System Audio nagrywa dźwięk systemu. Równoczesny odsłuch przez Output Device w tej samej i w innej sesji nie powoduje podwójnego dźwięku ani pętli w nagraniu.
- [ ] Opóźnienie odsłuchu Input Device → Output Device nie przekracza 50 ms, zmierzone pętlą kablową (wyjście → wejście interfejsu audio) i porównaniem impulsu w nagraniu zewnętrznym programem.
- [ ] Przełączanie On/Off każdego bloku przetwarzania i zmiana każdego parametru w trakcie nagrywania sinusa daje zero nieciągłości poza zmianą poziomu lub barwy.
- [ ] Speech Denoise na pliku testowym w repozytorium (mowa + różowy szum) obniża RMS fragmentów bez mowy o co najmniej 10 dB przy sile 100%. Przy sile 0% sygnał jest niezmieniony.
- [ ] Limiter z sufitem −1 dBFS zatrzymuje sygnał testowy +6 dBFS na poziomie nie wyższym niż −1 dBFS. Compressor i EQ zmieniają poziom i widmo zgodnie z ustawieniami w testach automatycznych na sygnałach syntetycznych.
- [ ] Pliki WAV 16 i 24 bit, FLAC 16 i 24 bit oraz Ogg Opus (16, 96 i 256 kbit/s) w stereo i mono są poprawne według `ffprobe` (format, częstotliwość, kanały, głębia, przepływność) i odtwarzają się w VLC.
- [ ] Dwie sesje działają równolegle przez 30 minut, każda nagrywa własny plik, a obie korzystają z tego samego mikrofonu. Oba pliki przechodzą analizę ciągłości.
- [ ] Sesja z trzema źródłami, Speech Denoise, Limiterem i Recorderem zużywa średnio poniżej 15% jednego rdzenia. Pamięć procesu rośnie o mniej niż 50 MB w ciągu 3 godzin.
- [ ] Zamknięcie przechwytywanej aplikacji w trakcie sesji daje stan „Waiting”, nagranie trwa (cisza), a po ponownym uruchomieniu aplikacji dźwięk wraca bez restartu sesji.
- [ ] Odłączenie i ponowne podłączenie mikrofonu USB w trakcie sesji daje błąd bloku, ciszę w nagraniu i automatyczne wznowienie.
- [ ] Odmowa zgody na nagrywanie dźwięku (build podpisany Developer ID) daje błąd bloku z opisem i przyciskiem otwierającym Ustawienia systemowe. Po udzieleniu zgody i ponownym uruchomieniu sesji przechwytywanie działa.
- [ ] Zabicie procesu aplikacji (`kill -9`) w trakcie nagrywania WAV, FLAC i Ogg Opus: po ponownym starcie każdy plik jest odtwarzalny do ostatniej zapisanej sekundy i ma oznaczenie „Recovered”.
- [ ] Zapełnienie małego wolumenu testowego zatrzymuje rekorder z komunikatem „Disk full”, plik jest odtwarzalny, a drugi rekorder na innym dysku nagrywa dalej.
- [ ] Po wyraźnej zgodzie użytkownika na wysyłkę do notaryzacji (i z jego certyfikatem Developer ID w sekretach CI) DMG instaluje podpisaną i notaryzowaną aplikację, która uruchamia się bez ostrzeżeń Gatekeepera. Bez tej zgody kryterium jest sprawdzane do etapu podpisanego, nienotaryzowanego DMG.

Edytor, sesje i lista nagrań (wszystkie systemy):
- [ ] Edytor odrzuca z komunikatem: cykl, połączenie bloku z samym sobą, połączenie do źródła, duplikat połączenia, zmianę struktury podczas działania sesji.
- [ ] Tworzenie, zmiana nazwy, duplikowanie (bez nagrań) i usuwanie sesji z potwierdzeniem działają. Działającej sesji nie da się usunąć.
- [ ] Po restarcie aplikacji sesje, grafy, pozycje bloków i parametry są identyczne jak przed zamknięciem.
- [ ] Zamknięcie okna działającej sesji jej nie zatrzymuje. Wyjście z aplikacji przy działających sesjach pyta o potwierdzenie i poprawnie zamyka pliki.
- [ ] Lista nagrań pokazuje nazwę, datę, czas, format i przebieg fali dla każdego nagrania. Odtwarzanie, pauza i przewijanie kliknięciem w przebieg fali działają.
- [ ] Zmiana nazwy nagrania zmienia nazwę pliku na dysku. Usunięcie przenosi plik do kosza po potwierdzeniu. Plik usunięty poza aplikacją ma oznaczenie „Missing”.
- [ ] Dwa rekordery z tym samym szablonem nazwy tworzą dwa pliki z sufiksem, bez nadpisania.
- [ ] Recorder bez wejścia pokazuje „No input connected” i nie tworzy pliku.
- [ ] Ustawienia domyślnego folderu, formatu i motywu działają i są zachowane po restarcie.
- [ ] Ostrzeżenie o sprzężeniu pojawia się, gdy ścieżka z Input Device prowadzi do Output Device.

Windows 11 i Linux (PipeWire), na fizycznych maszynach:
- [ ] Application przechwytuje dźwięk odtwarzacza testowego i Chrome. Sesja 30-minutowa „Application + Input Device → Limiter → Recorder” przechodzi analizę ciągłości i synchronizacji (zmiana przesunięcia poniżej 50 ms).
- [ ] System Audio nagrywa dźwięk systemu bez pętli przy włączonym odsłuchu.
- [ ] Output Device, wszystkie bloki przetwarzania i wszystkie formaty zapisu działają jak na macOS (te same testy automatyczne i weryfikacja `ffprobe`).
- [ ] Zamknięcie i ponowne uruchomienie przechwytywanej aplikacji oraz odłączenie mikrofonu USB zachowują się jak na macOS.
- [ ] Dwie sesje działają równolegle przez 30 minut ze wspólnym mikrofonem, a oba pliki przechodzą analizę ciągłości.
- [ ] Windows: wyłączony dostęp do mikrofonu daje błąd bloku z przyciskiem otwierającym ustawienia prywatności.
- [ ] Linux: aplikacja działa w sesji Wayland i X11.

CI:
- [ ] CI buduje aplikację i przechodzi testy automatyczne na runnerach macOS 14, macOS 15, Windows i Linux.

## UX, teksty i zachowanie interfejsu

Stany bloku: Idle, Running, Waiting, Bypassed (Off), Warning, Error. Każdy ma odrębny wygląd na płótnie, a szczegóły są w zakładce Info.

Teksty (UI po angielsku):
- „Waiting for Slack to start…”
- „Audio recording permission required. Open System Settings”
- „Microphone access is turned off. Open Privacy Settings”
- „Requires macOS 14.2 or later”
- „No input connected”
- „Clipping”
- „Monitoring a microphone through speakers can cause feedback. Use headphones.”
- „Disk full. Recording stopped at 1:02:13”
- „This connection would create a loop”
- „Stop the session to edit connections”
- „N sessions are running. Stop them and quit?”
- „Delete session “Spotkania”? Its recordings stay on disk in ~/Music/audio-recorder.”
- „Move “Spotkanie 20261013 1400” to Trash?”

Puste stany: nowa sesja pokazuje płótno z podpowiedzią „Drag blocks from the library to start”. Lista nagrań bez pozycji: „No recordings yet”. Lista sesji bez pozycji: „Create your first session”.

Klawiatura i okno: Delete lub Backspace usuwa zaznaczony blok lub połączenie (gdy sesja stoi), Esc czyści zaznaczenie, Cmd/Ctrl+N tworzy sesję. Minimalny rozmiar okna sesji: 900 × 600 px.

## Dane

- Pliki sesji (graf, pozycje, parametry) w katalogu danych aplikacji danego systemu, w czytelnym formacie tekstowym z numerem wersji schematu.
- Nagrania w folderze wybranym przez użytkownika. Domyślnie `~/Music/<nazwa aplikacji>` na macOS, `%USERPROFILE%\Music\<nazwa aplikacji>` na Windows i `$XDG_MUSIC_DIR/<nazwa aplikacji>` na Linux (zapasowo `~/Music/<nazwa aplikacji>`).
- Indeks nagrań (sesja, start, czas trwania, format, cache przebiegu fali) w katalogu danych aplikacji.
- Lokalny plik logu z rotacją (5 plików po 10 MB), bez treści audio.
- Brak telemetrii, kont i jakiejkolwiek komunikacji sieciowej.

## Scenariusze QA

- Ścieżka główna na każdym systemie: nagranie sesji z odtwarzaczem testowym, mikrofonem i limiterem, analiza ciągłości i synchronizacji, odtworzenie z listy nagrań.
- Realne spotkanie Slack + przeglądarka + mikrofon na macOS (kontrola odsłuchem, uzupełnienie testu skryptowego).
- System Audio z odsłuchem w tej samej i innej sesji: brak pętli.
- Wszystkie formaty i warianty zapisu: weryfikacja `ffprobe` i odtwarzanie w VLC.
- Sesje równoległe ze wspólnym mikrofonem.
- Uprawnienia: pierwsze użycie, odmowa, cofnięcie zgody w trakcie działania sesji.
- Aplikacja źródłowa zamknięta przed startem i w trakcie sesji.
- Odłączenie urządzenia USB w trakcie i zmiana domyślnego urządzenia systemowego.
- Brak miejsca na dysku.
- Awaria (`kill -9`) w trakcie nagrania każdego formatu i odzyskanie plików.
- Edytor grafu: wszystkie niedozwolone połączenia i edycja struktury w trakcie działania.
- Sesje: tworzenie, duplikowanie, zmiana nazwy, usuwanie, usuwanie działającej sesji, zamknięcie okna działającej sesji, wyjście z aplikacji przy działających sesjach.
- Lista nagrań: odtwarzanie, przewijanie, zmiana nazwy, kosz, „Missing”, kolizja nazw.
- Trwałość: restart i porównanie grafów oraz parametrów.
- Ustawienia i motyw.
- Wydajność: 3-godzinna sesja, pomiar CPU i pamięci.
- Instalacja z DMG na czystym koncie macOS.
- Linux: Wayland i X11. Windows: wyłączony mikrofon w ustawieniach prywatności.

## Ryzyka

- GPUI jest przed wersją 1.0, a gpui-kit 0.7.3 opiera się na migawce `gpui-pre` utrzymywanej przez Longbridge, a nie na wydaniu Zeda. Aktualizacje mogą wymagać zmian w kodzie UI.
- gpui-kit nie ma komponentu grafu bloków ani pokręteł. Edytor trzeba napisać od zera na canvasie GPUI.
- Jakość GPUI na Windows i Linux jest słabiej udokumentowana niż na macOS. Obsługa wielu okien może różnić się między systemami.
- Na macOS odmowa zgody może objawiać się ciszą zamiast błędem. Wykrywanie odmowy może wymagać heurystyki (np. brak jakichkolwiek danych przez kilka sekund przy działającym źródle).
- macOS 14 i 15 są testowane tylko automatycznie w CI, bez prawdziwego przechwytywania (runnery CI nie mają zgód ani urządzeń audio). Błędy specyficzne dla tych wersji mogą wyjść dopiero u użytkowników.
- Przechwytywanie procesów pomocniczych różni się między systemami i aplikacjami.
- Minimalna wersja Windows dla process loopback nie jest jeszcze potwierdzona w dokumentacji Microsoft. Biblioteka PipeWire dla Rust jest przed wersją 1.0.
- Synchronizacja źródeł z różnych zegarów wymaga kompensacji dryfu. Błąd tutaj psuje długie nagrania.
- Przetwarzanie w czasie rzeczywistym wymaga braku alokacji i blokad w wątku audio. Naruszenia dają trzaski. Sesje równoległe zwiększają obciążenie.
- Zakres MVP (sześć bloków przetwarzania, edytor grafu, sesje równoległe, przechwytywanie na trzech systemach) jest duży. Ograniczeniem jest czas, stąd ustalona kolejność i cięcie etapów 5 i 6. Po cięciu pierwsze wydanie obejmuje tylko macOS, a kryteria Windows i Linux przechodzą razem z etapami do kolejnego wydania.
- Buildy Windows bez podpisu kodu pokazują ostrzeżenie SmartScreen.
- Nagrywanie rozmów bez zgody uczestników może być nielegalne w części jurysdykcji. Odpowiedzialność leży po stronie użytkownika.

## Założenia

- Interfejs tylko po angielsku (potwierdzone).
- Licencja MIT OR Apache-2.0 (potwierdzone).
- Wiele sesji działa równolegle (potwierdzone). Każda sesja ma własne okno, jak w Audio Hijack.
- Struktura grafu zablokowana w czasie działania sesji, parametry edytowalne na żywo.
- Wewnętrzny format przetwarzania: 48 kHz, float 32-bit, stereo.
- Apple Silicon, macOS 14.2+ (potwierdzone). Konto Apple Developer zapewnia użytkownik (potwierdzone).
- Fizyczne maszyny z Windows i Linux do ręcznego QA (potwierdzone).

## Pytania otwarte

- Docelowa nazwa aplikacji (roboczo „audio-recorder”). Nie blokuje planu: nazwa będzie zdefiniowana w jednym miejscu i używana w nazwie pakietu, folderze nagrań i katalogu danych. Trzeba ją ustalić przed pierwszą publikacją.
