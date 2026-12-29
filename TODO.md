# Plan razvoja Pisarnice

Ovo je predlog redosleda rada. Označene stavke već postoje u programu.
Uputstvo za instalaciju i korišćenje nalazi se u [README.md](README.md).

## 1. Sledeći korak — nastavak prethodne sesije

Cilj je da korisnik posle urednog zatvaranja može da nastavi rad na istom
mestu. Oporavak posle pada treba da radi i kada je pamćenje sesije isključeno.

- [ ] Dodati opciju za pamćenje sesije u **Edit → Preferences** i u TOML konfiguraciju.
- [ ] Sačuvati redosled tabova, aktivni tab, putanje, kodiranje, položaj kursora i pomeraj prikaza. Snimiti stanje pre uklanjanja tabova pri izlasku.
- [ ] Pri pokretanju spojiti prethodnu sesiju sa fajlovima iz komandne linije bez duplih tabova. Prednost dati eksplicitnom skoku na red.
- [ ] Preskočiti obrisane ili nedostupne fajlove uz kratko obaveštenje. Ako je fajl skraćen, postaviti kursor na najbližu važeću poziciju.
- [ ] Razdvojiti sesije istovremeno otvorenih prozora i sprečiti da jedan prozor obriše stanje drugog.
- [ ] Proveriti da se namerno odbačene izmene ne vraćaju i da se oporavljena kopija može pregledati odvojeno od originala.

**Ručna provera** — Otvori tri fajla, promeni redosled tabova i postavi kursor
u sredinu drugog fajla. Zatvori program, skrati taj fajl i pokreni Pisarnicu
sa putanjom trećeg fajla. Proveri redosled, položaj kursora i broj tabova.

## 2. Pouzdanost i privatnost

- [ ] Omogućiti podešavanje intervala oporavka i isključivanje kopija za osetljive dokumente. Jasno prikazati šta se dešava sa postojećim kopijama.
- [ ] Dodati testove za pun disk, nedostupan direktorijum i oštećenu kopiju. Greška jednog dokumenta ne sme sprečiti oporavak ostalih.
- [ ] Proveriti promenu originala tokom samog upisa velikog fajla, između početne provere i konačnog preimenovanja.
- [ ] Dodati potvrdu za ponovno učitavanje dokumenta sa izmenama. Otkazivanje mora sačuvati tekst, selekciju i istoriju izmena.
- [ ] Ponuditi čuvanje kopije direktno iz upozorenja o spoljnoj izmeni.

## 3. Veliki dokumenti i pretraga

- [ ] Izmeriti vreme otvaranja, pretrage i potrošnju memorije na fajlovima od 1, 10 i 100 MiB. Uključiti fajl sa jednim veoma dugim redom.
- [ ] Smanjiti potrošnju memorije pri **Replace All** za česta poklapanja. Proveriti da jedna komanda Undo vraća ceo prethodni sadržaj.
- [ ] Omogućiti prekid duge pretrage i sprečiti primenu zastarelih rezultata posle izmene teksta.
- [ ] Dodati pretragu regularnim izrazima uz testove za neispravan izraz, prazna poklapanja i Unicode tekst.

## 4. Svakodnevni rad

- [ ] Lista nedavno otvaranih fajlova sa opcijama za brisanje i isključivanje istorije.
- [ ] Dijalog za odlazak na red putem prečice Ctrl+G.
- [ ] Prevod interfejsa na srpski, latinicom i ćirilicom.
- [ ] Podeljeni prikaz sa nezavisnim pomeranjem sadržaja.
- [ ] Pretraživa lista komandi i njihovih prečica.

## 5. Priprema izdanja

- [ ] Dodati tekstove licenci MIT i Apache-2.0 u koren projekta.
- [ ] Automatizovati pokretanje testova na GitHubu za izmene glavne grane i predloge izmena.
- [ ] Proveriti izgradnju Arch paketa iz sveže kloniranog repozitorijuma.
- [ ] Proveriti otvaranje, čuvanje, clipboard i prikaz na Waylandu i X11 uz oba načina iscrtavanja.
- [ ] Dodati snimke svetle i tamne teme u README i beleške o izdanju u CHANGELOG.md.

## Već implementirano

- [x] Tabovi, prelamanje teksta, bojenje sintakse, pretraga i zamena.
- [x] UTF-8 sa ili bez BOM oznake, Windows-1250 i ISO-8859-2.
- [x] Ručni izbor kodiranja pri učitavanju i konverzija uz proveru podržanih znakova.
- [x] Provera promena na disku pre čuvanja, uključujući rad bez pozadinske provere.
- [x] Pozadinske kopije izmenjenih dokumenata i oporavak posle prekida procesa.
- [x] Arch Linux paket, ikone i prečica za meni aplikacija.
