# AirMic

Das Android-Handy als kabelloses Mikrofon unter Linux. Ein Schalter auf dem Handy, fertig: Am PC
erscheint „AirMic (Handy)“ als zusätzlicher Audioeingang in Discord, OBS und allen anderen Programmen.
Alles bleibt im lokalen Netz, ohne Cloud, Konto oder Telemetrie.

**Stand: 0.1.0, früher Prototyp.** Getestet mit PipeWire im Container und mit der App im Emulator,
noch nicht auf einem echten Linux-Desktop mit USB-Audio-Interface.

## Einrichten

**Linux** (PipeWire ab 1.0, z. B. ab Ubuntu 24.04):

    sudo apt install ./airmic_0.1.0_amd64.deb
    airmic

Unter GNOME ist für das Tray-Symbol die Erweiterung „AppIndicator“ nötig. Ohne Tray geht alles auch
über die Kommandozeile, siehe `airmic --help`. Mit aktiver Firewall:

    sudo ufw allow 47130 && sudo ufw allow 5353/udp

**Android** (ab Version 10): APK installieren, am PC im Tray-Menü „Handy koppeln …“ wählen (oder
`airmic pair`) und den Code in der App scannen. Danach finden sich beide von selbst wieder, auch mit
neuen IP-Adressen.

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

Die angezeigte Latenz ist geschätzt und enthält nicht den Aufnahmeweg im Handy.

## Sicherheit

Der QR-Code enthält den Fingerabdruck des PC-Zertifikats und einen Einmal-Code. Die Steuerung läuft
über TLS 1.3, der Ton über AES-256-GCM mit neuem Schlüssel je Verbindung. Nur gekoppelte Geräte kommen
durch. Audio wird nirgends gespeichert. Details: [docs/PROTOKOLL.md](docs/PROTOKOLL.md).

## Entwickeln

| Ordner | Inhalt |
|---|---|
| `linux/` | Empfänger in Rust. `engine.rs` ist der Kern: Puffer, Verlustüberdeckung, Taktausgleich |
| `android/` | App in Kotlin und Compose |
| `tools/` | Build, PipeWire-Test und `.deb` in Docker |

    cd linux && cargo test --release        # läuft auch auf dem Mac, simuliert 2 × 8 Stunden
    ./tools/build-linux.sh                  # baut und testet auf $HOST, Ergebnis in dist/linux
    cd android && ./gradlew assembleDebug

Ohne Linux testen: `airmic run --sink wav:test.wav` nimmt auf, was das Handy sendet, und `airmic sim CODE`
spielt ein Handy.

## Als Nächstes

- [ ] Test auf dem echten Linux-PC mit USB-Interface, tatsächliche Latenz messen
- [ ] Acht Stunden Dauerbetrieb mit echtem Handy
- [ ] Oboe/AAudio statt AudioRecord für kürzere Aufnahmewege
- [ ] Kachel für die Android-Schnelleinstellungen
- [ ] Opus für schwaches WLAN, Rauschunterdrückung, macOS-Empfänger
