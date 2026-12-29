<div align="center">
  <img src="assets/icon-128.png" width="96" height="96" alt="Ikona Pisarnice">
  <h1>Pisarnica</h1>
  <p>A lightweight text and code editor for Linux, built with Rust and Slint.</p>
  <p><a href="#instalacija">Instalacija</a> · <a href="#prečice">Prečice</a> · <a href="#podešavanja">Podešavanja</a> · <a href="TODO.md">Plan razvoja</a></p>
</div>

Pisarnica otvara beleške, konfiguracione fajlove i izvorni kod u tabovima.
Možeš da otvoriš stari dokument sa slovima **č, ć, š, ž i đ**, proveriš kodiranje
i sačuvaš ga u izvornom formatu ili kao UTF-8. Ako se program neočekivano
zatvori, pri sledećem pokretanju ponudiće ti oporavljene dokumente u zasebnim tabovima.

- **Uređivanje** — automatsko uvlačenje, pomeranje i dupliranje redova, poništavanje i vraćanje izmena.
- **Pretraga** — isticanje rezultata, razlikovanje velikih i malih slova, pojedinačna i grupna zamena.
- **Prikaz** — bojenje sintakse, brojevi redova, prelamanje dugih linija, svetla i tamna tema.
- **Linux** — Wayland i X11, softversko ili GPU iscrtavanje, paket za Arch Linux.

## Instalacija

Za izgradnju iz izvornog koda potrebni su Rust, Cargo, sistemski alati za
kompajliranje i Git. Za dijaloge za otvaranje i čuvanje fajlova koristi se
`xdg-desktop-portal` sa odgovarajućim dodatkom za tvoje grafičko okruženje.

```sh
git clone https://github.com/Kosava/Pisarnica.git
cd Pisarnica
```

Iz korena projekta izaberi jedan od sledećih postupaka.

### Arch Linux

Uz instaliran `base-devel`, pokreni kao običan korisnik. Paket uključuje ikone
i prečicu u meniju aplikacija.

```sh
cd packaging
makepkg -si
pisarnica
```

[PKGBUILD](packaging/PKGBUILD) koristi izvorni kod iz roditeljskog direktorijuma.
Zato zadrži celu strukturu projekta pri izgradnji paketa.

### Cargo

Za lokalnu izgradnju i pokretanje bez instalacije pokreni

```sh
cargo build --release --locked
./target/release/pisarnica
```

Za instalaciju izvršnog fajla u Cargo direktorijum koristi `cargo install --path . --locked`.
Proveri da li je `~/.cargo/bin` u promenljivoj `PATH`.

## Pokretanje

Sledeći primeri koriste instaliranu komandu `pisarnica`.

```sh
pisarnica README.md TODO.md            # Svaki fajl u svom tabu
pisarnica +42 src/main.rs              # Pređi na red 42
pisarnica src/main.rs:42               # Isti skok za postojeći fajl
pisarnica --renderer software          # Softversko iscrtavanje
pisarnica --config ./moj-config.toml   # Drugi konfiguracioni fajl
pisarnica --help
```

## Kodiranje i završeci redova

Novi dokumenti koriste **UTF-8**. Pisarnica prepoznaje i UTF-8 sa BOM oznakom.
Ako sadržaj nije ispravan UTF-8, program pokušava da izabere Windows-1250
ili ISO-8859-2. Ta dva kodiranja dele mnoge znakove, pa procena može biti pogrešna.
Izabrano kodiranje vidiš u statusnoj traci.

| Šta želiš da uradiš | Postupak |
| --- | --- |
| Ispraviš pogrešno prikazana slova | Pre uređivanja izaberi **Encoding → Reopen as** i odgovarajuće kodiranje. |
| Prebaciš ispravno prikazan tekst u UTF-8 | Izaberi **Encoding → Convert to UTF-8**, pa sačuvaj fajl. |
| Zadržiš original i napraviš konvertovanu kopiju | Posle konverzije pritisni **Ctrl+Shift+S** i izaberi drugo ime. |
| Promeniš završetke redova | Klikni na **LF** ili **CRLF** u statusnoj traci. |

Ako izabrano kodiranje ne podržava neki znak, čuvanje se zaustavlja.
Za tekst koji sadrži i ćirilicu izaberi UTF-8.

## Zaštita i oporavak dokumenata

Kada drugi program promeni ili obriše otvoreni fajl, Pisarnica proverava stanje
na disku pre upisa. Izaberi **Save As** za zasebnu kopiju ili **Keep my version**
pa **Save** ako želiš da upišeš svoju verziju preko one na disku.
**Reload** učitava sadržaj sa diska samo kada nema nesačuvanih izmena.

U **Edit → Preferences → Recovery interval (s)** izaberi interval od 1 do 60
sekundi. Pisarnica podrazumevano svakih pet sekundi proverava izmene i u pozadini
zapisuje kopije za oporavak. Posle prekida rada otvori tab **Recovered**,
pregledaj tekst i sačuvaj ga pomoću **Save As**. Original se pri oporavku ne menja.
Izmene posle poslednjeg završenog upisa mogu biti izgubljene.

Kopije sadrže nešifrovan tekst i čuvaju se u privatnom direktorijumu
`${XDG_STATE_HOME:-$HOME/.local/state}/pisarnica/recovery/`.
Uspešno čuvanje ili namerno odbacivanje izmena uklanja kopiju.
Za osetljiv dokument isključi **File → Recovery Copies for This Tab**.
Pisarnica tada uklanja postojeću kopiju tog taba i preskače ga pri sledećem
čuvanju sesije. Original ostaje na disku. Podešavanje važi samo za taj tab.
Kada ponovo otvoriš fajl, kopije su opet uključene.

## Prečice

| Radnja | Tasteri |
| --- | --- |
| Novi prazan tab | `Ctrl+T` ili `Ctrl+N` |
| Otvaranje dokumenta | `Ctrl+O` |
| Sačuvaj / sačuvaj kao | `Ctrl+S` / `Ctrl+Shift+S` |
| Zatvori tab / izađi iz programa | `Ctrl+W` / `Ctrl+Q` |
| Sledeći / prethodni tab | `Ctrl+Tab` / `Ctrl+Shift+Tab` |
| Izaberi tab po broju | `Alt+1` do `Alt+9` |
| Poništi / vrati izmenu | `Ctrl+Z` / `Ctrl+Y` |
| Pronađi / zameni | `Ctrl+F` / `Ctrl+H` |
| Sledeći / prethodni rezultat | `F3` / `Shift+F3` |
| Dupliraj / obriši red | `Ctrl+D` / `Ctrl+Shift+K` |
| Pomeri red gore / dole | `Alt+↑` / `Alt+↓` |
| Prelamanje dugih redova | `Alt+Z` |
| Uvećaj / smanji / vrati veličinu | `Ctrl++` / `Ctrl+-` / `Ctrl+0` |
| Prikaži ili sakrij meni | `Ctrl+Shift+M` |

## Podešavanja

Otvori **Edit → Preferences** ili direktno izmeni fajl preko **Edit → Edit config.toml**.
Podrazumevani direktorijum je `${XDG_CONFIG_HOME:-$HOME/.config}/pisarnica/`.
Vrednosti sačuvane kroz interfejs u `state.toml` imaju prednost nad odgovarajućim
stavkama u `config.toml`, čak i uz opciju `--config`.

Uključi **Edit → Preferences → Remember session** za vraćanje tabova posle
urednog izlaska. Opcija je podrazumevano isključena. Pisarnica pamti putanje,
redosled, aktivni tab, kodiranje, kursor i pomeraj prikaza u
`${XDG_STATE_HOME:-$HOME/.local/state}/pisarnica/sessions/`. Svaki otvoreni prozor
koristi zaseban direktorijum. Isključivanje opcije briše sesiju tog prozora.
Oporavak posle pada radi nezavisno. Odbačene izmene se ne čuvaju u sesiji.

Ako sakriješ okvir prozora, izaberi **View → Restore Window Decorations**.
Za skriveni meni koristi **Ctrl+Shift+M**. Ako upravljač prozora ignoriše zahtev,
u labwc sa podrazumevanim prečicama otvori meni prozora preko **Alt+Space**
i uključi dekoracije.

Primer podešavanja za pisanje teksta u svetloj temi

```toml
[font]
family = "monospace"
size = 16

[editor]
word_wrap = true
remember_session = true
recovery_seconds = 5
tab_width = 4
insert_spaces = true

[theme]
mode = "light"
```

Komanda `pisarnica --print-default-config` ispisuje sva podrazumevana podešavanja
sa komentarima. Posle izmene izaberi **View → Reload Config**. Za promenu načina
iscrtavanja (`auto`, `software` ili `femtovg`) ponovo pokreni program.

## Razvoj

Iz korena projekta pokreni `cargo run --locked` za razvojnu verziju ili
`cargo test --locked` za testove. [Plan razvoja](TODO.md) sadrži otvorene zadatke
i predloge za proveru svake funkcije.

| Deo projekta | Uloga |
| --- | --- |
| [src/document.rs](src/document.rs) | Tekst u Ropey strukturi, selekcija i istorija izmena |
| [src/editor.rs](src/editor.rs) | Tabovi, navigacija i priprema vidljivih redova |
| [src/fileio.rs](src/fileio.rs) i [src/recovery.rs](src/recovery.rs) | Čitanje, čuvanje i oporavak |
| [src/highlight.rs](src/highlight.rs) i [src/search.rs](src/search.rs) | Bojenje sintakse pomoću Syntecta i pretraga |
| [ui/](ui/) i [src/bridge.rs](src/bridge.rs) | Slint komponente i povezivanje sa Rust kodom |

## Licenca

Projekat je dostupan pod licencom MIT ili Apache-2.0, po izboru korisnika,
kako je navedeno u [Cargo.toml](Cargo.toml).
