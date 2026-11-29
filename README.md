# mail-sort

Sortiert ein IMAP-Postfach. Bekannte Absender und Newsletter-Header laufen über Regeln, ohne Modell. Nur der Rest geht an ein lokales Ollama. Ohne `--apply` wird nichts verschoben.

Die Ordner sind die echten Ordner auf dem Server. Bei Gmail sind das dieselben Labels wie in Thunderbird und in der Gmail-App. Papierkorb, Spam, Gesendet, Entwürfe und alles unter `[Gmail]/` werden nicht angelegt und nicht als Ziel benutzt.

## Einrichten

```bash
cargo install --path .
mkdir -p ~/.config/mail-sort
cp config.example.toml ~/.config/mail-sort/config.toml
cp categories.example.toml ~/.config/mail-sort/categories.toml
cp rules.safety.example.toml ~/.config/mail-sort/rules.toml
cp prompt.md ~/.config/mail-sort/prompt.md
```

`config.toml` anpassen. Das Passwort nur in der Umgebung:

```bash
export MAIL_PASSWORD='…'
```

Für den Timer dieselbe Zeile in `~/.config/mail-sort/env` speichern, als `MAIL_PASSWORD=…`.

### Ollama

Als User-Service (Daemon dauerhaft, Modell nur bei Bedarf im RAM dank `keep_alive` in `config.toml`):

```bash
mkdir -p ~/.config/systemd/user
cp contrib/ollama.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now ollama.service
```

Manuelle Dry-Runs (`mail-sort`) starten Ollama nicht selbst — solange `ollama.service` aktiv ist, reicht die API unter `http://localhost:11434`. Das Modell aus `config.toml` muss einmal geladen sein (`ollama pull …`).

Wenn du abgemeldet bist und Timer/Ollama trotzdem laufen sollen: `loginctl enable-linger $USER`.

## Befehle

Alle Befehle mit `--config-dir ~/.config/mail-sort`, wenn die Dateien nicht im aktuellen Verzeichnis liegen.

```bash
mail-sort suggest
```

Schreibt `categories.suggested.toml` und `rules.suggested.toml` aus den letzten Mails und den schon vorhandenen Ordnern. Es wird nichts angelegt und nichts verschoben. Den Entwurf prüfen und danach als `categories.toml` und `rules.toml` übernehmen.

```bash
mail-sort init-folders
```

Legt fehlende Ordner aus `categories.toml` an. Vorhandene Labels bleiben.

```bash
mail-sort
mail-sort --apply
```

Der erste Lauf protokolliert nur (`decisions.jsonl` und eine Zeile pro Mail). `--apply` verschiebt. Dieselbe Mail wird nicht erneut klassifiziert, solange Regeln, Kategorien, Prompt, Schwelle und Modell gleich bleiben. Eine Änderung daran entscheidet noch nicht verschobene Mails neu. `max_per_run` in `config.toml` begrenzt, wie viele neue Mails ein Lauf anfasst. `0` heißt alle offenen. Mit `unread_only = true` werden nur ungelesene Mails (IMAP `UNSEEN`) neu klassifiziert.

## Timer

Erst einschalten, wenn der Dry-Run passt. Der Stundenjob setzt voraus, dass `ollama.service` läuft (`Requires=`).

```bash
mkdir -p ~/.config/systemd/user
cp contrib/ollama.service contrib/mail-sort.service contrib/mail-sort.timer ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now ollama.service
systemctl --user enable --now mail-sort.timer
```

Der Timer startet etwa stündlich: erst Dry-Run, dann `--apply` gegen `~/.config/mail-sort-hourly`. Thunderbird muss dafür nicht offen sein. Verschobene Mails erscheinen dort, sobald der Ordner neu geladen wird.

## Wenn etwas falsch liegt

Die Mail in Thunderbird in den richtigen Ordner ziehen und eine Regel in `rules.toml` ergänzen. Der nächste Lauf kennt sie, ohne dass das Programm neu gebaut wird.
