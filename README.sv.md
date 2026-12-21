# zemterm

*[English](README.md)*

En snabb terminal med flikar för Linux, skriven i Rust. Ett enda binärt program utan Qt/GTK – bara
libc länkas in, X11/Wayland laddas dynamiskt.

- Flikar som kan dras, byta namn och flyttas till andra fönster, med titlar som i Konsole
  ("katalog : program") som skript kan sätta
- Fjärrflikar över ssh, med värdens tmux-sessioner i menyn
- Flikgrupper: en sparad uppsättning flikar med kommandon, t.ex. ssh-sessioner som alltid ska vara uppe
- `--connect`: ett fönster vars flikar alla körs på en annan dator och finns kvar där, som i tmux,
  när fönstret stängs eller anslutningen bryts
- Bilder och filer som klistras in eller släpps i Claude Code och Codex, även på en annan dator
- Tal till text via en Whisper-server, rättat av en LLM
- Röda flikar medan ett program kör som root
- Konsoles färgscheman, ljusa eller mörka menyer som följer skrivbordet
- Engelska eller svenska (Inställningar → Språk)

## Installera

### Debian och Ubuntu

På Debian 12 eller senare och Ubuntu 22.04 eller senare (x86_64) laddar du ner `.deb`-filen
från [Releases](https://github.com/OlleHall/zemterm/releases) och installerar den:

```sh
sudo apt install ./zemterm_*_amd64.deb
```

Paketet innehåller zemterm, agenten för `--connect`, `zemtermwrap` och menyposten.
`packaging/deb.sh` bygger det av de färdiga programfilerna.

### Från källkoden

zemterm behöver Rust 1.88 eller senare.

```sh
cargo build --release
install -Dm755 target/release/zemterm ~/.local/bin/zemterm
install -Dm644 packaging/zemterm.desktop ~/.local/share/applications/zemterm.desktop
install -Dm755 packaging/zemtermwrap ~/.local/bin/zemtermwrap
```

Agenten för `--connect` (se nedan) byggs statiskt så att den fungerar på andra Linux-datorer,
och läggs bredvid zemterm:

```sh
rustup target add x86_64-unknown-linux-musl     # en gång
cargo build --release -p zemterm-agent --target x86_64-unknown-linux-musl
install -Dm755 target/x86_64-unknown-linux-musl/release/zemterm-agent ~/.local/bin/zemterm-agent
```

```
zemterm [--workdir KATALOG] [--connect VÄRD] [--group NAMN] [-e KOMMANDO [ARGUMENT...]]
zemterm [--workdir KATALOG] --start-profile NAMN
```

## Högerklicksmenyn

- Kopiera / Klistra in / Markera allt
- Ny flik, Nytt fönster
- [Spara startprofil…](#startprofiler)
- **Teckensnitt och storlek**: Större, Mindre, Ange storlek…, Standardstorlek, snabbval av storlek
  och teckensnitt, Välj teckensnitt… (sökbar lista med förhandsvisning), Spara som standard
- **Teckenkodning**: UTF-8 samt ISO-8859-x, Windows-125x, KOI8, Shift_JIS, EUC-JP, GBK/GB18030,
  Big5, EUC-KR, IBM437/850 m.fl., grupperade per region. Gäller fliken.
- Byt namn på flik, flytta flik, flytta flik till nytt fönster, rensa historik, helskärm
- **Inställningar…** – standardteckensnitt, storlek, kodning, skal, historik, flikrad
  (visas alltid/vid behov/aldrig, överst/nederst), utseende, språk, rullningslist. Sparas och
  används vid start.

Högerklick på flikraden ger flikmenyn (där kan flikraden även flyttas till botten/toppen).

Ändringar av teckensnitt via meny/kortkommandon gäller den aktuella fliken. *Standard* är det som
är satt i Inställningar (eller via "Spara som standard") och används för nya flikar och vid start.

## Kortkommandon

| Funktion | Tangent |
|---|---|
| Ny flik / nytt fönster | Ctrl+Shift+T / Ctrl+Shift+N |
| Stäng flik / stäng fönster | Ctrl+Shift+W / Ctrl+Shift+Q |
| Nästa / föregående flik | Shift+Höger, Ctrl+PgDown / Shift+Vänster, Ctrl+PgUp |
| Flytta flik vänster / höger | Ctrl+Shift+Vänster / Ctrl+Shift+Höger |
| Gå till flik 1–9 | Alt+1 … Alt+9 |
| Flytta flik till nytt fönster | Ctrl+Shift+L |
| Byt namn på flik | Ctrl+Alt+S |
| Kopiera / klistra in (en bild klistras in som fil, se --connect) | Ctrl+Shift+C / Ctrl+Shift+V |
| Klistra in markering | Shift+Insert, mittenklick |
| Markera allt | Ctrl+Shift+A |
| Större / mindre / standardstorlek | Ctrl++ / Ctrl+- / Ctrl+0 (även Ctrl+mushjul) |
| Ange teckenstorlek | Ctrl+Alt+F |
| Rulla rad / sida | Shift+Upp/Ned, Shift+PgUp/PgDown |
| Rulla till början / slutet | Ctrl+Shift+Home / Ctrl+Shift+End |
| Rensa historik och återställ | Ctrl+Shift+K |
| Inställningar | Ctrl+Shift+, |
| Talläge på/av | Ctrl+Shift+M (ändras under Inställningar → Tal till text) |
| Helskärm | Ctrl+Shift+F11 |
| Visa menyn | Menu-tangenten |

När teckenstorleken ändras visas den nya storleken en kort stund mitt i terminalen.
Flikar kan även dras med musen, stängas med mittenklick och byta namn med dubbelklick.
Dubbelklick på tom yta i flikraden öppnar ny flik.

Dubbelklicka var som helst i en länk som `https://www.zemware.se` för att markera hela
adressen, även om den radbryts. Klistra in med mittenknappen eller kopiera med Ctrl+Shift+C.

## Fliktitlar från skript

Fliken heter automatiskt "katalog : program". Ett program kan sätta flikens namn med samma
escape-sekvens som Konsole använder (OSC 30), och en tom titel går tillbaka till den automatiska:

```sh
printf '\033]30;%s\007' "server" > /dev/tty   # fliken heter "server"
printf '\033]30;\007' > /dev/tty             # tillbaka till automatisk titel
```

`zemtermwrap` (i `packaging/`) gör detta runt ett kommando, på samma sätt som `konsolewrap`,
och fungerar i både zemterm och Konsole:

```sh
if [ "$KONSOLE_DBUS_SERVICE" ] || [ "$TERM_PROGRAM" = zemterm ]; then
        alias ssh='zemtermwrap -s ssh'     # fliken heter som servern
        alias sudo='zemtermwrap sudo'      # fliken heter "sudo ..."
fi
```

Ett namn du själv sätter med "Byt namn på flik" visas igen när kommandot är klart.

Titlar som program sätter med OSC 0/2 (t.ex. "root@server: ~" från skalet på andra sidan av ssh)
försvinner när ditt eget skal är tillbaka i förgrunden, även om anslutningen bröts. Titlar som
skalet självt sätter ligger kvar.

## Fjärrflikar (ssh och tmux)

Pilen bredvid + i flikraden (eller högerklick på +) och "Ny fjärrflik" i högerklicksmenyn listar
hostarna under Inställningar → Fjärranslutningar. Varje host har en undermeny:

- **Logga in med ssh**: ny flik som kör `ssh host`.
- **tmux: namn**: ny flik som kör `ssh -t host tmux attach-session -t =namn`.
- **Ny tmux-session**: ny flik med `tmux new-session` på hosten.

tmux-sessionerna hämtas när hostens undermeny öppnas, med
`ssh -o BatchMode=yes host tmux list-sessions`. Inloggningen måste alltså fungera utan lösenord
(nyckel eller ssh-agent). Annars syns felet i menyn, men "Logga in med ssh" fungerar ändå.

Fliken stängs när ssh avslutas normalt (utloggning eller detach från tmux). Om anslutningen
misslyckas eller bryts (ssh avslutas med kod 255, eller ett fel direkt vid start) ligger fliken
kvar med felet: Enter ansluter igen, Esc stänger.

Hostarna sparas i konfigurationsfilen:

```toml
[[remote]]
name = "janeway"          # namn i menyn (tomt = målet)
host = "root@janeway"     # ssh-mål
ssh_args = "-p 2222"      # extra flaggor till ssh, separerade med mellanslag
```

## Flikgrupper

Högerklick → **Öppna flikgrupp** (finns även i menyn vid + och i flikradens meny) öppnar en grupp
flikar i fönstret, t.ex. ssh-sessioner till några enheter som alltid ska vara uppe. Varje flik kan ha
ett namn, ett kommando och en katalog. Kommandot skrivs in i flikens skal när skalet har startat, som
om du skrev det själv: när det avslutas (t.ex. när ssh-anslutningen bryts) är du kvar i skalet och
kör det igen med pil upp och Enter. Namnet från gruppen går före titlar som program sätter (t.ex. en
ssh-wrapper); "Byt namn på flik" ersätter det.

Grupperna ändras under Öppna flikgrupp → Hantera flikgrupper…. **Spara flikarna som grupp…** gör en
ny grupp av fönstrets flikar: deras namn, katalog och det som kör i dem.

Har gruppen flera ssh-flikar och är ssh-nyckeln inte upplåst än (som efter en omstart), frågar bara
den första ssh-fliken efter lösenordet. De andra väntar och ansluter när nyckeln finns i
ssh-agenten, så lösenordet skrivs en gång. Enter i en väntande flik ansluter den direkt, och
avbryts den första (fel lösenord, Ctrl+C) ansluter de andra och frågar själva. zemterm frågar den
agent som ssh i fliken använder (`SSH_AUTH_SOCK` från ssh-processen, även när skalets startfiler
sätter den), och väntar bara när ssh lägger nycklar i agenten (`AddKeysToAgent`, se `ssh -G`).

`zemterm --group=Enheter` öppnar ett nytt fönster med bara gruppens flikar, t.ex. från KDE:s autostart
så att de är uppe direkt efter en omstart.

Ett `--connect`-fönster har egna flikgrupper som sparas i värdens profil (se nedan) och inte ärver
de lokala; de lokala syns inte där och värdens syns inte lokalt. `zemterm --connect=janeway
--group=Loggar` öppnar janeways grupp Loggar och kör flikarna där.

```toml
[[group]]
name = "Enheter"

[[group.tab]]
name = "Router"
command = "ssh admin@10.0.0.1"

[[group.tab]]
name = "Switch"
command = "ssh admin@10.0.0.2"
dir = "~/logg"                # tomt = hemkatalogen
```

Autostart i KDE, t.ex. `~/.config/autostart/zemterm-enheter.desktop`:

```ini
[Desktop Entry]
Type=Application
Name=zemterm: Enheter
Exec=zemterm --group=Enheter
Icon=utilities-terminal
```

## Startprofiler

För ett rutnät med 2×2 fönster kan du öppna det första med `zemterm --group=Enheter`.
Tryck **Ctrl+Shift+N** tre gånger för att öppna fler fönster i samma instans.
Lägg till tre flikar i varje nytt fönster med **Ctrl+Shift+T** och placera fönstren.
Högerklicka i terminalen eller på flikraden, välj **Spara startprofil…** och ange
`standard`. Bekräfta en gång till om du vill ersätta en befintlig profil.

```sh
zemterm --start-profile standard
```

Varje start öppnar en ny uppsättning fönster. Profilen sparar bildskärm, relativ
position och storlek, aktiv flik och flikarnas ordning. Hela flikgrupper sparas med
namn så att ändringar i gruppen följer med. Manuellt öppnade SSH-flikar känns
också igen om hela fönstret matchar exakt en sparad SSH-grupp i samma ordning.
Övriga flikar öppnas med nya skal. Program som körs och terminalhistorik sparas aldrig.

Profilerna ligger i `~/.config/zemterm/start-profiles/`. I varje `[[window]]` anger
`rect = [0.0, 0.0, 0.5, 0.5]` den övre vänstra fjärdedelen. Ange `tabs = ["Enheter"]`
för en grupp eller `tabs = [4]` för fyra skal. Åtgärden för kortkommandon heter
`save_start_profile`. Startprofiler är lokala och kan inte kombineras med
`--connect`, `--group` eller `-e`.

Fönsterplaceringen fungerar i X11 och KDE Plasma 6 med Wayland. I KDE används
ett tillfälligt KWin-skript som behöver `python3-dbus` och `python3-gi`. Då sparas
synliga fönster från samma instans på det aktuella virtuella skrivbordet och
rutnätet lämnar plats för paneler. Andra Wayland-skrivbord styr placeringen själva
och där går det inte att spara layouten.

## Fönster på en annan dator (--connect)

`zemterm --connect=janeway` öppnar ett fönster där alla flikar körs på janeway, som om zemterm hade
startats där, medan fönstret, typsnitten, urklippet och mikrofonen är lokala (så talläget fungerar
också). Ny flik, nytt fönster och fjärrflikar startas på janeway, och fliktitlarna ("katalog :
program"), röda root-flikar och nya flikar i samma katalog fungerar som vanligt. Fönstertiteln
slutar med "zemterm @ janeway".

VÄRD är ett namn under Inställningar → Fjärranslutningar (då används även dess ssh-flaggor) eller
ett ssh-mål som `root@192.0.2.10`. I fjärrmenyn finns också "Nytt fönster" under varje värd.

Alla flikar går genom en enda ssh-anslutning till `zemterm-agent` på värden. Agenten kopieras dit
automatiskt, till `~/.local/zemterm/`, första gången och när den ändrats. Den finns för x86_64; på
andra datorer (t.ex. routrar) körs flikarna med vanlig ssh i stället, med färre funktioner.
Inloggningen sker utan terminal, så den måste fungera med nyckel eller ssh-agent, eller med en
lösenordsdialog via `SSH_ASKPASS` (ksshaskpass i KDE).

### Flikarna finns kvar på värden

Flikarna lever kvar på värden när fönstret stängs, när anslutningen bryts eller när datorn du sitter
vid dör, ungefär som i tmux: nästa `zemterm --connect=janeway`, från vilken dator som helst, öppnar
fönstren igen med samma flikar, samma skärm och samma historik, och program som Claude Code har
fortsatt att arbeta under tiden. Med `-e` öppnas kommandot i ett eget fönster bredvid de återställda.

Med `zemterm --connect=janeway --group=Loggar` öppnas bara **ett fönster**. Om samma
grupp finns kvar frånkopplad återansluter zemterm till flikarna och deras program utan att
köra startkommandona igen. Övriga fönster kan du öppna via **Fönster på janeway** vid
nyfliksknappen. Om gruppen har ändrats, redan visas någonstans eller inte kan identifieras
öppnas den med nya flikar.

Zemterm kommer ihåg gruppens terminalnummer i `~/.cache/zemterm/groups/` på klienten.
Utan den informationen kan en grupp kännas igen på flikarnas sparade namn och ordning
om minst en flik har ett namn och det bara finns en möjlig matchning.

- **Stänga fönstret** kopplar loss det; flikarna fortsätter på värden. Fliken (Ctrl+Shift+W) eller
  skalet som avslutas tar däremot bort fliken även där. Högerklick på flikraden → "Stäng fönstret och
  avsluta flikarna" avslutar alla flikar i fönstret.
- **Fönster på värden** i menyn vid nyfliksknappen visar värdens fönster som inte syns här: sådana
  som stängts, och sådana som visas på en annan dator. Väljer du ett öppnas det här; visades det på
  en annan dator står det där att fliken har flyttats, och Enter hämtar tillbaka den.
- **Bruten anslutning:** flikarna säger det, och Enter ansluter igen till samma terminaler.
- **Två datorer samtidigt** fungerar: var och en har sina fönster, och ett nytt `--connect` öppnar
  bara de fönster som ingen visar. En dator som inte svarar längre (som har dött utan att
  anslutningen stängts) ger upp sina fönster när en ny ansluter.
- **Omstart av värden** avslutar alla program. Agenten sparar löpande fönstren och varje fliks
  namn, katalog och teckenkodning. Efter en omstart öppnas flikarna igen med nya skal i samma
  kataloger, och en rad överst säger vad som kördes där.
- **Ny version:** när en nyare zemterm ansluter tar dess agent över efter den gamla utan att
  flikarna märker det (andra anslutningar bryts och får ansluta igen). En äldre zemterm kan ansluta
  till en nyare agent men ersätter den inte.

Det sköts av en server per användare på värden (`zemterm-agent --server`) som startar vid första
anslutningen och avslutas när den sista fliken är stängd. Den har en terminalemulator per flik för
att kunna visa skärmen igen. Dess filer ligger i `~/.local/zemterm/` (`server-VÄRDNAMN.log` om
något går fel). Som tmux flyttar den sig och flikarna ur ssh-inloggningens cgroup till en egen
systemd-scope (`zemterm-agent-PID.scope`), så att de överlever när anslutningen tar slut även där
logind dödar inloggningens processer (`KillUserProcesses=yes`, som i KDE neon). Det kräver att
användarens systemd fortsätter köra, alltså `loginctl enable-linger` eller en annan inloggning. Program i
flikarna når ssh-agenten från den senaste anslutningen som vidarebefordrar en
(`SSH_AUTH_SOCK` pekar på en länk som följer med).

### Bilder och filer till Claude Code och Codex

Claude Code och Codex läser själva bilden i urklipp när man trycker Ctrl+V, och det går inte på en
annan dator ("no image over SSH"). När något av dem körs i en `--connect`-flik tar zemterm därför
Ctrl+V: finns det en bild i urklipp kopieras den till värden och sökvägen klistras in, vilket de
tolkar som bilden (`[Image #1]`). Finns ingen bild går Ctrl+V fram som vanligt.

Ctrl+Shift+V gör detsamma i alla flikar och program när urklipp har en bild men ingen text; i en
lokal flik sparas den lokalt. En fil som dras till en `--connect`-flik kopieras också till värden
(högst 48 MB, inte kataloger) och får sökvägen där i stället för den lokala.

Filerna sparas i `~/.cache/zemterm/files/` där skalet körs och är läsbara bara för dig.
Zemterm och agenten tar bort filer som är äldre än ett dygn vid start, när en ny fil sparas
och var tionde minut medan de körs. Med vanliga ssh-flikar (utan `--connect`) kan zemterm inte kopiera dit.

### Profil per värd

Inställningar som görs i ett sådant fönster sparas i `~/.config/zemterm/hosts/janeway.toml`, och
bara det som skiljer sig från de vanliga inställningarna. Ändrar du till exempel teckenstorleken
eller färgschemat gäller det bara janeway, medan allt annat följer de vanliga inställningarna.
Skiljer sig inget finns ingen fil. Flikgrupperna är däremot värdens egna och ärver inte de lokala;
de står i profilen så länge värden har några. Fjärranslutningarna, talläget och språket är
gemensamma för alla fönster. När du sparar uppdateras bara de fält du har ändrat. Om två fönster
ändrar samma fält gäller den senaste sparningen. Listan med fjärranslutningar och listan med
flikgrupper räknas som var sitt fält.

### I KDE-menyn

Spara t.ex. som `~/.local/share/applications/zemterm-janeway.desktop`:

```ini
[Desktop Entry]
Type=Application
Name=zemterm @ janeway
Exec=zemterm --connect=janeway
Icon=utilities-terminal
Terminal=false
Categories=System;TerminalEmulator;
```

## Tal till text

Mikrofonen längst till höger i flikraden, Ctrl+Shift+M eller "Talläge" i högerklicksmenyn slår på
talläget. Flikraden blir grön (även när den annars är dold), och det du säger skrivs i den aktiva
fliken i fönstret som senast hade fokus när du gör en paus på ungefär en sekund. Texten och
eventuellt Enter går till samma flik även om du byter flik under tiden. Stänger du fliken
kastas resultatet. Talläget fungerar även i ssh och tmux. Mikrofonen blir röd medan du pratar
och orange medan texten tolkas.

Varje yttrande skickas till en Whisper-server, och texten rättas sedan av en LLM med ett
OpenAI-kompatibelt chat completions-API: upplästa tecken blir tecken ("h t t p s kolon snedstreck
snedstreck" blir `https://`, "bindestreck bindestreck release" blir `--release`), kommandon stavas
rätt och ett kommando får ingen avslutande punkt. Vanlig text lämnas som den är. Utan LLM-URL klistras
Whispers text in direkt, och servern gör då själv om upplästa tecken. LLM:ens instruktioner följer
zemterms språk (`src/dictation_prompt_sv.txt`, `src/dictation_prompt_en.txt`).

Whisper-servern får inspelningen som en WAV-fil i multipart-fältet `file` (plus
`response_format=json`) och svarar med JSON som har texten i `text`.

Texten klistras in som vid vanlig inklistring, utan Enter, om inte "Tryck Enter automatiskt efter
inklistring" är ikryssat. Nästa yttrande läggs till efter ett mellanslag, tills du skriver något själv.

Inställningar → Tal till text… (eller högerklick på mikrofonen):

- **Whisper-URL**, **LLM-URL** och **LLM-modell**. Bara `http://` stöds.
- **Spela in via SSH**: när zemterm körs på en annan dator än den du sitter vid (t.ex. med
  X-forwarding) spelas ljudet in där med `ssh värd arecord …`. Inloggningen måste fungera utan
  lösenord. Tomt betyder den här datorn.
- **Ljudenhet (ALSA)**: enheten för `arecord`, oftast `default`.
- **Taltröskel**: hur starkt ljudet måste vara för att räknas som tal. Höj den om bakgrundsljud
  tas för tal.
- **Kortkommando**: klicka och tryck en ny kombination (Backsteg tar bort den).

```toml
[voice]
whisper_url = "http://192.168.1.20:4488/transcribe"
llm_url = "http://192.168.1.20:8001/v1/chat/completions"
llm_model = "min-modell"
ssh_host = "jag@skrivbordet"   # spela in på en annan dator, tomt = här
audio_device = "default"
threshold = 500
auto_enter = false
shortcut = "Ctrl+Shift+M"

[colors]
voice_bar = "#1f7a4d"          # flikradens färg i talläget
```

## Root-flikar

En flik blir röd när programmet i förgrunden kör som root, t.ex. efter `su`, `sudo -i` eller
under `sudo kommando`, och återgår när du lämnar root. zemterm kontrollerar varje sekund vilken
användare förgrundsprocessen har (via `/proc`), så det fungerar utan ändringar i skalet.

Inloggning som root på andra maskiner känns igen på ssh-kommandoraden: `ssh root@server`,
`ssh -l root server`, `ssh -o User=root server` och `ssh ssh://root@server`. Användare som bara
anges i `~/.ssh/config`, eller `sudo`/`su` på den andra maskinen, syns inte.
Stängs av under Inställningar → "Röd flik när den kör som root".

## Konfiguration

`~/.config/zemterm/zemterm.toml` (skapas när du sparar i Inställningar). Utöver det som finns i
dialogen kan enskilda färger, markörform, fönsterstorlek och kortkommandon sättas:

```toml
language = "sv"               # "en" (engelska) eller "sv" (svenska)
tab_bar_position = "bottom"   # "top" eller "bottom"
ui_theme = "system"           # "system", "light" eller "dark"
highlight_root = true         # röd flik när den kör som root

[colors]
root_tab = "#c0392b"          # färgen på root-flikar

[[keybindings]]
keys = "Ctrl+T"
action = "new_tab"

[[keybindings]]
keys = "Shift+Left"
action = "none"               # ta bort en standardbindning
```

Alla actions listas i filhuvudet i konfigurationsfilen.

`ui_theme` styr flikraden, menyerna och dialogerna (Inställningar → Utseende). `system` följer
skrivbordets färgschema: KDE:s `kdeglobals` (färgerna tas därifrån), annars GTK:s mörk/ljus-inställning.
Byter du färgschema i KDE uppdateras zemterm nästa gång fönstret får fokus. Terminalens egna färger
sätts separat under `[colors]`.

## Färgscheman

Inställningar → Färgschema har samma scheman som följer med Konsole (Breeze, Solarized, Vitt på
svart m.fl.) plus Breeze med svart bakgrund. Det valda schemat skrivs in under `[colors]`, så
färgerna kan sedan justeras för hand; då visas "Egna färger" i listan. Markeringsfärgen och färgen
på root-flikar behålls när du byter schema.

Egna Konsole-scheman (`.colorscheme`) i `~/.local/share/konsole/` eller `~/.local/share/zemterm/`
läggs till sist i listan.

## Tester

Kör `cargo test --workspace --locked` för enhetstesterna. Bygg med `cargo build --workspace --locked`
och kör sedan `python3 tests/gui.py` för att testa fönster och agent tillsammans i en separat
X11-miljö. Testerna använder simulerad ssh och ljudinspelning. De kräver Linux, Python 3, Xvfb,
xauth, xwininfo, xclip, libXtst och ett typsnitt med fast teckenbredd.

## Uppbyggnad

| Fil | Innehåll |
|---|---|
| `main.rs` | händelseloop och programtillstånd |
| `tabs.rs`, `groups.rs`, `connect.rs` | fönster, flikar, flikgrupper och återanslutning |
| `commands.rs`, `mouse.rs`, `clipboard.rs`, `menus.rs` | kortkommandon, mus, urklipp och menyinnehåll |
| `queue.rs` | begränsade skrivköer för terminaler och agentanslutningar |
| `window.rs` | layout, rendering av rutnät, flikrad, rullningslist |
| `session.rs`, `pty.rs` | skalprocess, PTY, läs-/skrivtrådar |
| `encoding.rs` | omkodning mellan PTY och UTF-8 |
| `font.rs` | typsnittssökning (fontdb), rastrering (swash), reservtypsnitt, glyfcache |
| `boxdraw.rs` | ramtecken, blocktecken och powerline ritas exakt per cell |
| `menu.rs`, `dialog.rs`, `dialog/` | popupmenyer och dialoger |
| `lang.rs` | gränssnittets språk: varje text på engelska och svenska |
| `schemes.rs` | färgscheman, inläsning av Konsoles `.colorscheme`-filer |
| `remote.rs` | fjärrflikar: ssh-kommandon, hämtning av tmux-sessioner, menyer |
| `agent.rs`, `proto.rs` | `--connect`: anslutningen till agenten, installation av den, protokollet |
| `upload.rs`, `inbox.rs` | bilder i urklipp och släppta filer sparas där skalet körs och klistras in som sökväg |
| `screen.rs` | en terminals skärm, historik och lägen som byte, för att visa den igen |
| `agent/` | `zemterm-agent`: servern som kör terminalerna på värden och läser /proc där, och det ssh startar |
| `dictation.rs`, `voice.rs`, `http.rs` | talläget: inspelning, taldetektering, Whisper och LLM-rättning (instruktionerna i `dictation_prompt_*.txt`) |
| `actions.rs`, `input.rs` | kortkommandon, tangent- och muskodning (xterm) |

Terminalemuleringen (VT-parser, rutnät, historik, markering) kommer från `alacritty_terminal`.

## Licens

zemterm får användas under valfri av

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT-licensen ([LICENSE-MIT](LICENSE-MIT))

Ett bidrag som du skickar in till zemterm licensieras på samma sätt, utan andra villkor, om du inte
uttryckligen säger något annat.
