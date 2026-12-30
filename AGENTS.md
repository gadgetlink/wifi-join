# AGENTS.md

## Projekt

- Zweck: Rust-Bibliothek, die WLAN-Netze sucht, ihnen beitritt, sie verlässt und vergisst. Bisher nur Linux mit NetworkManager (`nmcli`).
- Sprache und Version: Rust, Edition 2024
- Einstiegspunkt: `src/lib.rs`
- Erster Nutzer: `insta360-stream`. Der Crate bleibt trotzdem allgemein: nichts über Kameras, keine SSID-Muster.

| Datei | Aufgabe |
| --- | --- |
| `src/lib.rs` | Öffentliche Schnittstelle |
| `src/parse.rs` | Reine Funktionen: Ausgabe von `nmcli` lesen, Eingabe aufbereiten |
| `src/nmcli.rs` | `nmcli` starten, Verbindungsversuch überwachen |
| `src/monitor.rs` | Passwortabfragen in der Ausgabe von `nmcli device monitor` zählen |
| `src/keyring.rs` | Entscheiden, wie lange auf den Schlüsselbund des Desktops gewartet wird |
| `src/cancel.rs` | Laufende `join`-Aufrufe merken und abbrechen |
| `src/join.rs` | Abläufe: suchen, beitreten, verlassen, vergessen |
| `tests/fake-nmcli.sh` | Ersatz für `nmcli` in den Tests aus `src/join_tests.rs` |

## Befehle

| Zweck | Befehl |
| --- | --- |
| Bauen | `cargo build --all-targets --locked` |
| Alle Tests | `cargo test --locked` |
| Einzelner Test | `cargo test --locked changed_password_reuses_the_profile` |
| Linten | `cargo clippy --all-targets --locked -- -D warnings` |
| Formatieren | `cargo fmt` |
| Formatierung prüfen | `cargo fmt --check` |

## Regeln

- Größere Aufgaben zuerst planen: Module und Funktionen mit Aufgabe und Signatur auflisten und zeigen, dann Funktion für Funktion umsetzen.
- Code modular halten: eine Aufgabe pro Funktion, Parsen getrennt vom Starten von Prozessen.
- Jede neue Funktion und jeder behobene Fehler bekommt einen Test. Was ungetestet bleibt, nennen.
- `nmcli`, Profile und UUIDs nicht in Signaturen und Typen der öffentlichen Schnittstelle aufnehmen. Weitere Systeme sollen später ohne Änderung daran möglich sein.
- Keine Funktionen oder Optionen erfinden. Verhalten von `nmcli` in der Dokumentation oder im Quelltext der installierten Version nachschlagen.
- Neue Abhängigkeiten nur nach Rückfrage.
- Code, Doku und Commits auf Englisch, diese Datei auf Deutsch.
- Nicht ändern: `Cargo.lock` (erzeugt Cargo)

## Bekannte Fallen

- Falsch: das Passwort als Argument übergeben, protokollieren oder in eine Datei schreiben. Richtig: über stdin an `passwd-file /dev/stdin`. Grund: Argumente stehen in der Prozessliste.
- Falsch: am echten Rechner ungefragt verbinden, trennen oder Profile ändern, auch über `examples/wifi.rs` mit `join`, `leave` oder `forget`. Richtig: vorher fragen. Grund: Der Rechner verliert sonst das Internet.
- Falsch: das echte `nmcli` in einem automatischen Test aufrufen. Richtig: `tests/fake-nmcli.sh`.
- Falsch: aus bestandenen Tests schließen, dass das Verbinden klappt. Richtig: „nur gegen den Ersatz getestet“ angeben.
- Falsch: bei falschem Passwort auf eine Meldung von `nmcli` warten. Richtig: Rückfragen im `nmcli device monitor` zählen. Grund: NetworkManager fragt bis zum Zeitlimit von 90 s immer wieder nach.
- Falsch: jede Rückfrage zählen. Richtig: nur die des eigenen Profils und nur vor Ablauf von 23 s. Grund: Sonst gelten Abfragen anderer Netze und Verbindungsabbrüche als falsches Passwort.
- Falsch: das Passwort unverändert in den `passwd-file` schreiben. Richtig: `password_file` verwenden. Grund: `nmcli` entfernt Leerzeichen am Rand und wertet `\` aus.
- Falsch: `nmcli --ask` verwenden. Grund: Es kann das alte Passwort vorausfüllen, das neue würde angehängt.

## Wenn etwas fehlschlägt

1. Anhalten, nichts Neues bauen.
2. Den kleinsten Fall suchen, der noch fehlschlägt.
3. Eine Ursache vermuten, genau eine Sache ändern, erneut prüfen. Hilft es nicht, die Änderung zurücknehmen.
4. Nach drei erfolglosen Versuchen fragen: Was war erwartet, was kam heraus, was ist schon ausgeschlossen, eine konkrete Frage.

Nie Tests löschen, Toleranzen erhöhen oder Erwartungswerte anpassen, nur damit eine Prüfung besteht.

## Fertig, wenn

1. `cargo fmt --check && cargo clippy --all-targets --locked -- -D warnings && cargo test --locked` ohne Fehler durchläuft.
2. Nur Dateien geändert sind, die zur Aufgabe gehören.
3. Nicht ausgeführte Prüfungen in der Antwort genannt sind.
