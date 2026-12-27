# AirMic

Das Android-Handy oder der Mac als kabelloses Mikrofon unter Linux. Ein Schalter auf dem Handy, fertig: Am PC
erscheint „AirMic (Handy)“ als zusätzlicher Audioeingang in Discord, OBS und allen anderen Programmen.
Alles bleibt im lokalen Netz, ohne Cloud, Konto oder Telemetrie.

<img src="docs/fenster.png" width="360" alt="Das AirMic-Fenster mit verbundenem Handy, Geräteliste und Einstellungen">

- **Mikrofon nur bei Bedarf:** Das Handy nimmt erst auf, wenn am PC ein Programm zuhört. Abschaltbar.
- **Mehrere Handys:** koppeln, umbenennen, einzeln in der Lautstärke anpassen, entfernen. Eines ist aktiv,
  das zuletzt eingeschaltete übernimmt.
- **Verschlüsselt:** Steuerung und Ton, und nur gekoppelte Handys kommen durch.
- **Mac als Ersatz:** Ist das Handy leer oder aus, springt ein gekoppelter Mac als Mikrofon ein.
- **Findet sich selbst wieder**, auch nach Neustarts und mit neuen IP-Adressen.

## Einrichten

Alle Dateien liegen beim [neuesten Release](https://github.com/TheBigSchabowski/AirMic/releases/latest).
Nötig ist PipeWire ab 1.0, also zum Beispiel Ubuntu ab 24.04 oder ein aktuelles Arch.

**Ubuntu, Debian**

    sudo apt install ./airmic_0.3.0_amd64.deb

**Arch Linux**

    sudo pacman -U ./airmic-0.3.0-1-x86_64.pkg.tar.zst

**Android** (ab Version 10): APK installieren. Dann am PC **AirMic** öffnen, auf „Koppeln“ klicken und den
Code mit der App scannen.

**Mac** (ab macOS 13, Apple Silicon und Intel): `AirMic-0.3.0.dmg` öffnen und AirMic nach „Programme“ ziehen. Die App
ist nicht von Apple beglaubigt. Beim ersten Start blockt macOS sie deshalb; erlauben lässt sie sich unter
*Systemeinstellungen → Datenschutz & Sicherheit → „Dennoch öffnen“*. Danach am PC „Koppeln“ und „Code kopieren“
wählen, den Code am Mac einfügen und die Fragen nach Mikrofon und lokalem Netzwerk erlauben.

AirMic sitzt am Mac in der Menüleiste und wartet, solange ein Handy verbunden ist. Fällt es aus, übernimmt der Mac
nach einigen Sekunden, „Jetzt übernehmen“ holt das Mikrofon sofort. Der Mac muss wach und aufgeklappt sein; am
Netzteil hält AirMic ihn wach, solange er das Mikrofon ist. PC und Mac brauchen beide mindestens 0.3.

Mit aktiver Firewall muss das Heimnetz an Port 47130 dürfen. Bei `ufw`, mit deinem eigenen Netz:

    sudo ufw allow from 192.168.178.0/24 to any port 47130

Ohne Fenster geht alles auch über die Kommandozeile, siehe `airmic --help`. Das Symbol in der Leiste öffnet mit
einem Linksklick das Fenster; unter GNOME braucht es die Erweiterung „AppIndicator“.

**Umstieg von 0.1.0:** Die Android-App heißt intern jetzt anders und ist richtig signiert. Die alte bitte
deinstallieren und das Handy neu koppeln.

## Was AirMic am Audiosystem macht

Es meldet genau einen virtuellen Eingang an und sonst nichts. Standardgeräte, Verbindungen und
Abtastraten anderer Geräte bleiben unverändert; das prüft `tools/test-pipewire.sh` bei jedem Build.
Ist das Handy weg, bleibt der Eingang bestehen und liefert Stille, damit kein Programm auf ein anderes
Mikrofon wechselt.

## Latenz

Der Puffer passt sich dem WLAN an. Dazu kommt die Blockgröße, die PipeWire mit dem aufnehmenden
Programm aushandelt: 1024 Samples bedeuten 21 ms. Wer weniger will, setzt in
`~/.config/airmic/config.json` zum Beispiel `"node_latency": "256/48000"`. Das kann auch die Blockgröße
des USB-Interfaces verkleinern und ist deshalb ab Werk aus.

Die angezeigte Latenz ist geschätzt und enthält nicht den Aufnahmeweg im Handy. Mit „Mikrofon nur bei
Bedarf“ muss das Handy sein Mikrofon erst öffnen; fehlt dadurch der Anfang des ersten Wortes, schalte es ab.

## Sicherheit

In AirMic steckt kein gemeinsamer Schlüssel. Jeder PC erzeugt beim ersten Start seinen eigenen, jedes Handy
bekommt beim Koppeln ein eigenes Geheimnis und der Ton bei jeder Verbindung einen neuen Schlüssel. Wer
dieselbe App oder diesen Quelltext hat, kommt damit nicht in fremde Verbindungen.

Der QR-Code enthält den Fingerabdruck des PC-Zertifikats und einen Einmal-Code, der nach fünf Minuten
verfällt; bis dahin gehört er nicht in fremde Hände. Die Steuerung läuft über TLS 1.3, der Ton über AES-256-GCM.
Audio wird nirgends gespeichert. AirMic ist für das eigene Netz gedacht: Port 47130 bitte nicht im Router
freigeben. Details: [docs/PROTOKOLL.md](docs/PROTOKOLL.md).

## Entwickeln

| Ordner | Inhalt |
|---|---|
| `linux/` | Empfänger in Rust. `engine.rs` ist der Kern: Puffer, Verlustüberdeckung, Taktausgleich |
| `linux/window/` | Fenster mit GTK 4 und libadwaita, spricht nur über einen Unix-Socket mit dem Empfänger |
| `android/` | App in Kotlin und Compose |
| `mac/` | Mac als Mikrofon: Menüleisten-App in Swift |
| `tools/` | Build, PipeWire-Test und Pakete |

    cd linux && cargo test --release        # läuft auch auf dem Mac, simuliert 2 × 8 Stunden
    cargo build --release --workspace       # mit Fenster, braucht GTK 4.12 und libadwaita 1.5
    ../tools/install.sh target/release ~/.local
    ./tools/build-linux.sh                  # baut und testet auf $HOST, Ergebnis in dist/linux
    cd android && ./gradlew assembleDebug
    ./tools/build-mac.sh                    # am Mac, die Command Line Tools reichen

Ohne Linux testen: `airmic run --sink wav:test.wav` nimmt auf, was das Handy sendet, und `airmic sim CODE`
spielt ein Handy.

## Als Nächstes

- [ ] Acht Stunden Dauerbetrieb mit echtem Handy
- [ ] Oboe/AAudio statt AudioRecord für kürzere Aufnahmewege
- [ ] Kachel für die Android-Schnelleinstellungen
- [ ] Opus für schwaches WLAN, Rauschunterdrückung, macOS-Empfänger

## Lizenz

[MIT](LICENSE). Das Mikrofon-Symbol stammt aus den Material Icons von Google (Apache 2.0).
