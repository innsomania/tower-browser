# Tower Browser tasarım belirteçleri (D2)

Kaynak: onaylı D1 mockup'ı (`.apex/tasks/D2/d1-approved.html`) ve `crates/ui-shell/design/mockups/*.html`. Bu dosyadaki her sayı mockup'ların CSS'indeki değerle aynıdır; her değer bir kez yazılır.

Tema = A Obsidyen, B Grafit + Bronz, C Kutup; her biri açık ve koyu (6 varyant). Logo: `Creative Assets/Logo` (siyah-beyaz boğa); A teması logonun kendi renkleri.

## 1. Renkler (6 varyant)

| Belirteç | A koyu | A açık | B koyu | B açık | C koyu | C açık | Anlamı |
|---|---|---|---|---|---|---|---|
| band (bant tabanı) | `#0b0b0e` | `#ececf0` | `#101013` | `#f3eee8` | `#0d1522` | `#f3f4f7` | Güvenli alan bandının taban rengi |
| band-blob-1 | `#3a3a44` | `#ffffff` | `#4a3420` | `#ecd6bb` | `#1f3a5c` | `#cfe0f5` | Bant arka planındaki 1. ışık lekesi (radyal, %28/%45) |
| band-blob-2 | `#22222a` | `#c9c9d2` | `#2a2a30` | `#e4e4e8` | `#2a2f45` | `#e8dff3` | 2. ışık lekesi (radyal, %72/%55) |
| glass (cam dolgu) | `rgba(255,255,255,.08)` | `rgba(255,255,255,.55)` | `rgba(255,255,255,.08)` | `rgba(255,255,255,.55)` | `rgba(200,220,255,.10)` | `rgba(255,255,255,.55)` | Hap/ada dolgusu, arkasında blur |
| glass-border | `rgba(255,255,255,.14)` | `rgba(255,255,255,.8)` | `rgba(255,255,255,.14)` | `rgba(255,255,255,.8)` | `rgba(200,220,255,.18)` | `rgba(255,255,255,.8)` | Cam kenar çizgisi (1 px) |
| glass-solid | `#25252b` | `#f6f6f8` | `#26262b` | `#f9f6f2` | `#1b2535` | `#f7f9fc` | Blur yoksa veya “Saydamlığı azalt” açıksa opak yedek dolgu |
| text | `#f5f5f7` | `#1d1d1f` | `#f5f5f7` | `#1d1d1f` | `#eef3fa` | `#1d1d1f` | Ana metin ve simgeler |
| text-secondary | `rgba(245,245,247,.6)` | `rgba(29,29,31,.6)` | `rgba(245,245,247,.6)` | `rgba(29,29,31,.6)` | `rgba(238,243,250,.62)` | `rgba(29,29,31,.6)` | İkincil metin (alan adı, açıklama, ipucu) |
| accent | `#ffffff` | `#000000` | `#d9a066` | `#d9a066` | `#6fa3dc` | `#3a6ea5` | Vurgu: rozet, seçili satır dolgusu, halka, anahtar |
| accent-on | `#000000` | `#ffffff` | `#1a1208` | `#1a1208` | `#07121f` | `#ffffff` | Vurgu dolgusu üzerindeki metin/simge |
| accent-text | `#ffffff` | `#000000` | `#d9a066` | `#8f5a1c` | `#6fa3dc` | `#3a6ea5` | Vurgunun cam üzerinde METİN olarak rengi (kalkan penceresindeki sayılar, bağlantı) |
| accent-soft | `rgba(255,255,255,.16)` | `rgba(0,0,0,.08)` | `rgba(217,160,102,.18)` | `rgba(217,160,102,.22)` | `rgba(111,163,220,.2)` | `rgba(58,110,165,.14)` | Vurgunun %~18 şeffaf hâli (aktif satır, seçili çip) |
| accent-ring | `rgba(255,255,255,.5)` | `rgba(0,0,0,.45)` | `rgba(217,160,102,.55)` | `rgba(176,118,52,.6)` | `rgba(111,163,220,.6)` | `rgba(58,110,165,.55)` | Vurgunun %~55 şeffaf hâli (seçili satır çizgisi, adres alanı kenarı) |
| divider | `rgba(255,255,255,.18)` | `rgba(0,0,0,.12)` | `rgba(255,255,255,.18)` | `rgba(0,0,0,.12)` | `rgba(200,220,255,.2)` | `rgba(0,0,0,.12)` | Ayırıcı çizgi, ilerleme halkası izi |
| page-bg (sayfa zemini) | `#141417` | `#ffffff` | `#16161a` | `#ffffff` | `#121a26` | `#ffffff` | Bandın altındaki sayfa alanı (örnek içerik zemini) |
| skeleton-1 / -2 | `#2a2a30` / `#3a3a44` | `#ececf0` / `#dcdce2` | `#2a2a30` / `#4a3420` | `#efece8` / `#ecd6bb` | `#1f2a3a` / `#2a3b52` | `#eef2f8` / `#cfe0f5` | Örnek sayfa blokları |
| dim (loşlatma) | `rgba(0,0,0,.35)` | `rgba(0,0,0,.25)` | `rgba(0,0,0,.35)` | `rgba(0,0,0,.25)` | `rgba(0,0,0,.4)` | `rgba(0,0,0,.25)` | Arama panelinde sayfanın üstündeki örtü |
| pop (açılır cam) | `rgba(28,28,32,.72)` | `rgba(255,255,255,.78)` | `rgba(28,28,32,.72)` | `rgba(255,255,255,.78)` | `rgba(24,34,50,.74)` | `rgba(255,255,255,.78)` | Genişleyen ada, arama paneli, indirme paneli dolgusu |
| pop-border | `rgba(255,255,255,.16)` | `rgba(255,255,255,.9)` | `rgba(255,255,255,.16)` | `rgba(255,255,255,.9)` | `rgba(200,220,255,.18)` | `rgba(255,255,255,.9)` | Açılır cam kenarı |
| surface (kart) | `#1b1b20` | `#f6f6f8` | `#1d1d22` | `#faf7f3` | `#182233` | `#f6f8fb` | Ayarlar kartı zemini |
| field (alan) | `#0f0f12` | `#ffffff` | `#101013` | `#ffffff` | `#0f1722` | `#ffffff` | Giriş alanı / segment zemini |

Notlar:

- B açık: vurgu `#d9a066` (bronz) dolgu olarak kalır; metin olarak (`accent-text`) beyaz cam üzerinde okunurluk için koyulaştırılmış `#8f5a1c` kullanılır.
- C koyu: çelik mavisi koyu zeminde okunsun diye açılmış `#6fa3dc`; C açık tam istenen `#3a6ea5`.
- A: vurgu koyuda beyaz, açıkta siyah (logo tersine döner); yalnızca renk değil kontrast taşır.
- Pencere düğmeleri her varyantta sistem renkleridir: `#ff5f57`, `#febc2e`, `#28c840` (macOS'un kendisi çizer).
- Sitenin grup ikonu rengi sitenin favicon'undan gelir, temaya bağlı değildir.

### Özel vurgu rengi

Kullanıcı vurguyu seçince (Görünüm → Vurgu rengi) yalnızca şu belirteçler yeniden türetilir; diğerleri temada kalır.

| Belirteç | Türetme |
|---|---|
| accent | seçilen renk |
| accent-text | seçilen renk |
| accent-on | parlaklık > 0,6 ise `#111`, değilse `#fff` (parlaklık = 0,299R + 0,587G + 0,114B) |
| accent-soft | seçilen renk %18 şeffaf |
| accent-ring | seçilen renk %55 şeffaf |

## 2. Cam

| Katman | blur | doygunluk | Not |
|---|---|---|---|
| Hap, ada (sol/orta/sağ, arama, +) | 22 px | 180% | dolgu `glass`, kenar `glass-border` 1 px |
| Genişleyen ada (grup listesi) | 26 px | 180% | dolgu `pop`, kenar `pop-border`, gölge `0 20 50 rgba(0,0,0,.35)` |
| Kalkan açılır penceresi | 26 px | 180% | `pop`, gölge `0 20 50 rgba(0,0,0,.35)` |
| İndirmeler paneli | 26 px | 180% | `pop`, gölge `0 20 50 rgba(0,0,0,.35)` |
| Arama paneli | 30 px | 180% | `pop`, gölge `0 30 70 rgba(0,0,0,.45)`; arkada `dim` |
| macOS 26+ | sistem | sistem | Gerçek Liquid Glass; yukarıdaki değerler yalnızca bizim cam yedeğimiz |
| Yedek (opaklık) | yok | yok | Blur desteklenmiyorsa veya “Saydamlığı azalt” açıksa dolgu `glass-solid` (opak). Mockup: `@supports not (backdrop-filter)` |

## 3. Yarıçaplar

| Öğe | Değer |
|---|---|
| Pencere | 14 px |
| Sayfa alanı | 14 px (dört köşe) |
| Hap (38 px yükseklik → tam yuvarlak) | 19 px |
| Genişleyen ada | 20 px |
| Arama paneli | 22 px |
| İndirmeler paneli, kalkan penceresi | 18 px |
| Grup ikonu | 8 px |
| Rozet | 7 px |
| Liste satırı | 10 px |
| Adres alanı | 8 px |
| Ayarlar kartı | 14 px |
| Mod kartı | 12 px |
| Segment (dış / iç) | 9 px / 7 px |
| Giriş alanı | 8 px |
| Düğme | 15 px |
| Anahtar | 12 px |

## 4. Boşluk ve boyut

| Öğe | Değer |
|---|---|
| Güvenli alan bandı yüksekliği | 58 px (hap üstten 10 px, yükseklik 38 px, alttan 10 px) |
| Sayfa | bandın altında başlar (altına girmez) |
| Hap yüksekliği | 38 px |
| Pencere kenarından sol/sağ hap | 10 px |
| Hap içi yatay boşluk | ada: sol 7 / sağ 10 px; araç hapı: 14 px; sol hap: 12 px |
| Hap içi öğe aralığı | 10 px (araçlarda 14 px) |
| Arama ve yeni sekme hapı | 38 × 38 px, adadan 6 px boşluk (adanın ±44 px) |
| Ada genişliği | içeriğe göre; üst sınır = en küçük(460 px, pencere − 420 px); adres düzenlemede 480 px (900 px pencerede) |
| Başlık genişliği | en az 80 px, en çok 240 px (dar pencerede 130 / 100 px) |
| Pencere düğmeleri | 12 px daire, 8 px aralık |
| Grup ikonu | 24 × 24 px |
| Rozet | en az 14 × 14 px, ikonun sağ-üst köşesinde (−5 px), yalnızca sekme sayısı ≥ 2 |
| Simge boyutları (line) | 15 px: arama, “+”, kalkan, •••; arama ve “+” SVG çizgi ikonu, 38 px dairenin tam ortasında; 19 px: indirme oku (+ halka); çizgi 2,2 (SF Symbols tarzı, yuvarlak uç) |
| İndirme halkası | 19 px simge, 24'lük çizim alanında yarıçap 10, çizgi 2; yalnızca indirme sırasında |
| Genişleyen ada | iç boşluk 7 / 12 / 10 px; satır 6 × 8 px; liste en çok ~196 px sonra kaydırma |
| Arama paneli | genişlik en çok 600 px; üstten 84 px; satır 7 × 10 px |
| Kalkan açılır penceresi | 310 px genişlik, sağdan 10 px, üstten 54 px; iç boşluk 14 × 16 px |
| İndirmeler paneli | 380 px genişlik, sağdan 14 px, üstten 56 px |
| En küçük pencere genişliği | 480 px |
| Ayarlar | kenar çubuğu 190 px; içerik en çok 760 px; kart iç boşluk 4 × 16 px; satır aralığı 11 px |

### Dar pencere aşamaları

| Pencere | Davranış | Ada genişliği (üst sınır) | Merkez |
|---|---|---|---|
| 900 px | tam görünüm | 460 px | pencere ortası (450) |
| 700 px | 1) ada içeriği sıkışır: başlık kısalır, gruplar “+N” olur | 322 px | pencere ortası (350) |
| 560 px | 2) araçlar tek “•••” menüsüne toplanır (vurgu noktası: bildirim) | 280 px | pencere ortası (280) |
| 480 px (en küçük) | 3) ada yalnızca çakışmayı önlemek için ortadan kayar | 230 px | 255 (ortadan 15 px sağda) |

## 5. Yazı tipi (SF Pro; `-apple-system`)

| Rol | Boyut | Ağırlık |
|---|---|---|
| Gövde / ayar satırı | 13 px / satır 1,35 | 400 (etiket 500) |
| Aktif sekme başlığı | 13 px | 600 |
| Kalkan penceresi sayıları | 22 px, tabular rakam | 600, `accent-text` |
| Kalkan penceresi satırı | 12 px | 400 / 500 |
| Adres alanı, liste satırı, düğme | 12 px | 400 / 500 (düğme) |
| Alan adı (hover) | 13 px | 500, `text-secondary` |
| Rozet, grup harfi | 9 px | 700 |
| Bölüm etiketi (YOUTUBE, GEÇMİŞ) | 11 px, hafif harf aralığı | 600, `text-secondary` |
| İpucu / açıklama (küçük) | 11 px | 400, `text-secondary` |
| Arama paneli girişi | 22 px | 300 |
| Arama paneli satırı | 13 px | 400 |
| Ayarlar sayfa başlığı | 20 px, −0,01 em | 600 |
| Ayarlar bölüm başlığı, indirmeler paneli başlığı | 15 px | 600 |
| İndirme dosya adı | 13 px | 500 |

## 6. Hareket

| Hareket | Süre | Eğri | Reduce Motion |
|---|---|---|---|
| Ada genişleme/daralma, kayma, grup değişimi | 350 ms | cubic-bezier(.2,.8,.2,1) | anında (0 ms), yalnızca 120 ms solma |
| Genişleyen ada (grup listesi) açılış/kapanış | 350 ms | cubic-bezier(.2,.8,.2,1) | anında + 120 ms solma |
| Hover: başlık ↔ alan adı | 150 ms | ease-out (çapraz solma) | anında |
| Arama paneli açılış (loşlatma + panel) | 200 ms | cubic-bezier(.2,.8,.2,1) | 120 ms solma |
| Anahtar (toggle) kaydırma | 200 ms | cubic-bezier(.2,.8,.2,1) | anında |
| İndirme halkası ilerlemesi | 1000 ms (saniyede bir güncelleme) | linear | aynı (hareket değil, veri) |
| Animasyonlu bant arka planı | 14 s döngü, gidip-gelen | ease-in-out | durur (durağan kare) |
| İmleç yanıp sönme (adres, arama) | 1 s | steps(1) | yanıp sönmez |

Animasyonlu arka plan ayrıca şu durumlarda durur: pencere görünmezken, düşük pilde, Hareketi Azalt açıkken; kullanıcı arka planı seçebilir veya kapatabilir (Ayarlar → Görünüm).

Uygulama notu: bant kayması çekirdek animasyonuyla (Core Animation) yapılır; mockup'taki 0°→8° dönüş, durağan kareyle (dinlenme konumu) sıçrama olmasın diye -4°→+4° olarak ortalanır (aynı 8° aralık). Animasyon durunca bloblar dinlenme konumuna döner. Pencere kapanırken ve grup listesi kapanırken solma gösterilmez (pencere doğrudan gizlenir); açılışlar animasyonludur.

Mockup notu: statik mockup'ta yalnızca bant kayması, imleç ve anahtar hareketi canlıdır; diğer süreler bu tabloda belirtimdir (uygulama sırasında kodlanır).

