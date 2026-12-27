#!/bin/bash
# Ende-zu-Ende-Test gegen ein echtes PipeWire, gedacht für den Container aus Dockerfile.linux.
#   tools/test-pipewire.sh PFAD/ZU/airmic
set -uo pipefail
AIRMIC=$(realpath "$1"); CHECK=$(dirname "$(realpath "$0")")/check-wav.py
WORK=$(mktemp -d); export XDG_RUNTIME_DIR=$WORK/run XDG_CONFIG_HOME=$WORK/config HOME=$WORK
mkdir -p -m 700 "$XDG_RUNTIME_DIR"
export DBUS_SESSION_BUS_ADDRESS=unix:path=$XDG_RUNTIME_DIR/bus
dbus-daemon --session --address="$DBUS_SESSION_BUS_ADDRESS" --fork --nopidfile
FAILED=0
ok()   { echo "  ok      $1"; }
bad()  { echo "  FEHLER  $1"; FAILED=1; }
check(){ if eval "$2"; then ok "$1"; else bad "$1"; fi; }
until_true() { for _ in $(seq 50); do eval "$1" && return 0; sleep 0.2; done; return 1; }

audio_up() {
  pipewire >>"$WORK/pipewire.log" 2>&1 & PW=$!
  sleep 0.7; wireplumber >>"$WORK/wireplumber.log" 2>&1 & WP=$!
  pipewire-pulse >>"$WORK/pulse.log" 2>&1 & PP=$!
  until_true 'pactl info >/dev/null 2>&1' || { echo "PipeWire startet nicht"; cat "$WORK"/*.log; exit 1; }
  # Steht für das USB-Interface: ein Ausgang und ein Eingang.
  pactl load-module module-null-sink sink_name=usb_out rate=44100 >/dev/null
  pactl load-module module-null-sink sink_name=usb_in media.class=Audio/Source/Virtual rate=44100 >/dev/null
  pactl set-default-sink usb_out; pactl set-default-source usb_in; sleep 1
}
defaults() { pactl get-default-sink; pactl get-default-source; }
present()  { pactl list short sources | grep -qw airmic; }

audio_up
BEFORE=$(defaults); LINKS=$(pw-link -l | sort)
echo "1. Start"
"$AIRMIC" run >"$WORK/airmic.log" 2>&1 & AM=$!
check "virtuelles Mikrofon erscheint" "until_true present"
sleep 1
check "Standardgeräte unverändert" '[ "$(defaults)" = "$BEFORE" ]'
check "bestehende Verbindungen unverändert" '[ "$(pw-link -l | sort)" = "$LINKS" ]'

echo "2. Aufnahme, während parallel über das 'USB-Interface' gespielt wird"
CODE=$("$AIRMIC" pair | tail -1)
"$AIRMIC" sim "$CODE" 14 >"$WORK/sim.log" 2>&1 & SIM=$!
timeout 12 pw-cat --playback --target usb_out --rate 44100 --channels 2 --format s16 --raw /dev/zero 2>/dev/null & 
REC=(parecord --device=airmic --channels=1 --rate=48000 --format=s16le --file-format=wav)
# Kleine Blöcke wie bei einem Sprachprogramm, weiter unten noch einmal mit großen.
timeout 11 "${REC[@]}" --latency-msec=20 "$WORK/a.wav"
"$AIRMIC" status | sed 's/^/    /'
python3 -I "$CHECK" "$WORK/a.wav" && ok "Ton sauber" || bad "Ton sauber"
check "Rate des 'USB-Interface' unverändert" 'pactl list short sinks | grep usb_out | grep -q 44100'
wait $SIM

CODE=$("$AIRMIC" pair | tail -1)
"$AIRMIC" sim "$CODE" 12 >"$WORK/sim.log" 2>&1 & SIM=$!
timeout 11 "${REC[@]}" "$WORK/c.wav"
python3 -I "$CHECK" "$WORK/c.wav" && ok "Ton sauber bei großen Blöcken" || bad "Ton sauber bei großen Blöcken"
wait $SIM

echo "3. Mikrofon nur bei Bedarf"
json() { "$AIRMIC" status --json | python3 -I -c "import json,sys; print(json.load(sys.stdin)['$1'])"; }
CODE=$("$AIRMIC" pair | tail -1)
"$AIRMIC" sim "$CODE" 9 >"$WORK/sim.log" 2>&1 & SIM=$!
sleep 1; COUNT=$(json packets_received); sleep 1
check "ohne Zuhörer sendet das Handy nichts" '[ "$(json packets_received)" = "$COUNT" ] && [ "$(json listening)" = False ]'
timeout 2 "${REC[@]}" --latency-msec=20 "$WORK/d.wav"
check "mit Zuhörer sendet es" '[ "$(json packets_received)" -gt "$((COUNT + 200))" ]'
sleep 2.5; COUNT=$(json packets_received); sleep 0.5
check "danach wieder nichts" '[ "$(json packets_received)" = "$COUNT" ]'
wait $SIM

echo "4. Handy weg"
sleep 1
check "Mikrofon bleibt bestehen" present
timeout 3 "${REC[@]}" --latency-msec=20 "$WORK/b.wav"
check "liefert Stille statt nichts" 'python3 -I "$CHECK" "$WORK/b.wav" --silent'

echo "5. PipeWire-Neustart"
kill $PP $WP $PW; wait $PP $WP $PW 2>/dev/null; sleep 1; audio_up
check "Mikrofon meldet sich wieder an" "until_true present"
check "Standardgeräte unverändert" '[ "$(defaults)" = "$BEFORE" ]'

echo "6. Ende"
"$AIRMIC" quit; until_true "! kill -0 $AM 2>/dev/null"
check "beendet sich sauber" "! kill -0 $AM 2>/dev/null"
check "Mikrofon ist weg" "! present"
sed 's/^/    log: /' "$WORK/airmic.log"
kill $PP $WP $PW 2>/dev/null
exit $FAILED
