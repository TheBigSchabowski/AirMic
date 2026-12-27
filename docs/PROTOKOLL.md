# AirMic-Protokoll, Version 1

Der PC ist Server, das Handy verbindet sich. Ein Mac als Mikrofon verhält sich wie ein Handy. TCP und UDP benutzen denselben Port (Standard 47130).
Binärdaten in Text sind Base64url ohne Auffüllzeichen.

## Finden

mDNS-Dienst `_airmic._tcp` mit TXT `id` (die ersten 16 Zeichen des Zertifikat-Fingerabdrucks) und `v=1`.
Die Kennung ist nur ein Hinweis, echt ist der PC erst nach der Zertifikatsprüfung.

## Koppeln

QR-Code: `airmic://pair?v=1&fp=…&t=…&p=…&h=…&n=…`

| Feld | Bedeutung |
|---|---|
| `fp` | SHA-256 des Zertifikats (DER) |
| `t` | Einmal-Code, 128 Bit, 5 Minuten gültig |
| `p`, `h`, `n` | Port, IPv4-Adressen mit Komma getrennt, Rechnername |

Das Handy meldet sich mit dem Einmal-Code an und erhält ein dauerhaftes Geheimnis (256 Bit). Der PC
speichert davon nur den Hash.

## Steuerkanal

TLS 1.3. Das Handy akzeptiert genau das Zertifikat aus dem QR-Code. Nachrichten sind JSON, eine je Zeile.

| Richtung | Nachricht |
|---|---|
| Handy | `hello`: `proto`, `device_id`, `name`, `muted`, `standby`, dazu `pair_token` oder `secret` |
| PC | `welcome`: `name`, `udp_port`, `session`, `key`, `listen`, nach dem Koppeln `secret` |
| PC | `listen`: `active`, sobald ein Programm zuhört oder damit aufhört |
| PC | `error`: `code` = `unpaired`, `pairing_invalid`, `version`, `bad_request`, `busy` |
| Handy | `ping` alle 2 s: `t`, `rtt_us` |
| PC | `pong`: `t`, `latency_ms`, `loss_percent`, `in_use` |
| Handy / PC | `muted` / `set_muted`: `muted` |
| Handy / PC | `bye`; vom PC mit `code` = `replaced`, `disabled`, `unpaired` |

`listen` gibt es seit 0.2. Ist es `false`, öffnet das Handy sein Mikrofon nicht und schickt keinen Ton. Fehlt das
Feld, nimmt es immer auf. Ältere Apps übergehen die Nachricht, darum bleibt es bei Version 1.

Ohne Lebenszeichen gilt die Verbindung nach 7 s als beendet. Eine neue Anmeldung ersetzt die alte.

Mit `standby` = `true` meldet sich ein Ersatzmikrofon an (seit 0.3): Ist ein anderes Gerät verbunden, lehnt der PC
mit `busy` ab, und das Ersatzmikrofon fragt nach einigen Sekunden wieder. Eine Stummschaltung am PC bleibt bestehen,
wenn es einspringt. Beim Koppeln gilt `standby` nicht. Ältere PCs übergehen das Feld und ersetzen immer.

## Audiopaket (UDP, 512 Byte)

| Byte | Inhalt |
|---|---|
| 0–3 | `A` `M`, Version 1, Codec 1 (PCM, 16 Bit, Little Endian) |
| 4–7 | Sitzung, Big Endian |
| 8–15 | Paketnummer ab 0, Big Endian |
| 16–495 | 240 Samples (5 ms, 48 kHz, Mono), verschlüsselt |
| 496–511 | GCM-Prüfsumme |

AES-256-GCM mit dem Schlüssel aus `welcome`. Nonce: vier Nullbytes und die Paketnummer. Der Kopf ist
mitgeschützt. Wiederholte Pakete werden verworfen. Bei Stummschaltung und ohne Zuhörer sendet das
Handy nichts, die Paketnummer läuft danach ohne Lücke weiter.
