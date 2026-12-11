# Tower Browser tasarım özeti (M7 · D2)

Bu klasör M7 tasarım aşamasının çıktısıdır: onaylı D1 yerleşimi, 3 tema × açık/koyu belirteçleri ve statik mockup'lar. Mockup'lar tek dosyalık HTML'dir (ağ isteği yok); tarayıcıda açın, üstteki düğmelerle 6 tema varyantını ve "Hareketi azalt"ı deneyin.

- `tokens.md` — renk, cam, yarıçap, boşluk, boyut, yazı tipi, hareket değerleri (6 varyant).
- `mockups/topbar.html` — üst çubuk durumları (10 bölüm).
- `mockups/settings.html` — ayarlar ekranı.
- `mockups/downloads.html` — indirmeler paneli.

## Onaylı kararlar (15)

1. **Güvenli alan bandı** sayfanın ÜSTÜNDE; sayfa bandın altında başlar. Bandın arka planı animasyonlu görsel olabilir; animasyon pencere görünmezken, düşük pilde ve Hareketi Azalt açıkken durur; kullanıcı seçer veya kapatır.
2. **Yüzen cam haplar** bandın içinde (Chrome tarzı düz şerit yok). Desteklenen macOS sürümlerinde gerçek Liquid Glass, diğerlerinde kendi cam görünümümüz. Tam premium, Apple tarzı.
3. **Sol hap:** yalnızca macOS pencere düğmeleri.
4. **Orta "ada"** (Dynamic Island tarzı), PENCEREYE göre ortalı, genişliği içeriğine göre (boş alan yok), üst sınırı var. İçerik: otomatik site grupları (grup ikonu = site ikonu + sekme sayısı rozeti; tek sekme de gruptur; gruplama yerelde, siteye göre). Aktif sekmenin yalnızca BAŞLIĞI kendi grup ikonunun yanında, diğer grup ikonları arkasında; grup sırası sabit, geçiş yumuşak animasyonlu. Adada Tower Browser logosu yok.
5. **Adres gizli**, ada tıklanana kadar. Üzerine gelince başlık yerine kısa alan adı (örn. youtube.com). Tıklayınca başlık, seçili tam adres alanına döner, ada büyür; Esc / dışarı tıklama geri döner.
6. **Arama hapı:** yuvarlak, adanın SOLUNDA, 15 px büyüteç. Basınca (veya ⌘K) sayfa kararır, ortada Spotlight tarzı panel: açık sekmeler, geçmiş, yer imleri ve "web'de ara" satırı (kullanıcının arama motoru) tek listede; ↑↓ seç, ↩ aç, Esc kapat.
7. **Yeni sekme hapı:** yuvarlak "+", adanın SAĞINDA, 6 px boşluk.
8. **Sağ hap:** kalkan çizgi ikonu, indirme oku (yalnızca indirirken ince ilerleme halkası), menü "•••". SF Symbols tarzı tek renkli çizgi ikonlar, aynı boyut.
9. **Grup ikonuna tıklama:** ada aşağı doğru cam liste olarak açılır, sayfayı itmez; grubun sekmeleri başlıklarıyla, aktif vurgulu, satır başına ✕, uzun gruplarda kaydırma.
10. **Çok grup:** sığmayanlar "+N" ikonunda toplanır.
11. **Dar pencere sırası:** önce ada içeriği sıkışır, sonra araçlar tek menüde toplanır, ada yalnızca çakışmayı önlemek için ortadan kayar; ayrıca en küçük pencere genişliği (480 px).
12. **Renkler:** üç yön de tema olarak gelir, her biri açık VE koyu: A "Obsidyen" (siyah/beyaz, vurgu beyaz/siyah), B "Grafit + Bronz" (tek vurgu bronz `#d9a066`), C "Kutup" (buzlu beyaz, çelik mavisi `#3a6ea5`). Kullanıcı renkleri (en az vurgu) özelleştirebilir. D1'de eksik olan açık/koyu varyantlar aynı ruhla tasarlandı.
13. **Bilinen sorunlar için hedef görünüm:** engellenen reklamlar görünür boş boşluk bırakmaz; uzun sekme başlıkları okunur kalır ("…"-yalnız başlık yok). Düzeltmenin kendisi D3+ işidir.
14. **Kalkan = sayı yok.** Sağ hapta engelleme sayısı gösterilmez, yalnızca kalkan ikonu. Tıklayınca altında cam açılır pencere: bu sayfada ve toplam engellenen, en çok engellenen alan adları, bu site için gizlilik modu (Sıkı / Dengeli / Kapalı) ve gizlilik ayarları bağlantısı.
15. **"+" ve arama ikonları SVG çizgi ikonudur** ve yuvarlak hapın tam ortasındadır (metin "+" ortadan kayıyordu).

## Mockup kapsamı

Üst çubuk: normal, hover (alan adı), adres düzenleme, grup açık, arama açık, indirme sürüyor (halka), çok grup (+N), dar pencere 4 aşama (900 / 700 / 560 / 480 px), kalkan açılır penceresi, bilinen sorunlar (reklam boşluğu, uzun başlık). Ayarlar: genel / arama motoru, gizlilik modu + site istisnaları, kaynak modu (Performans / Dengeli / Agresif / Özel), indirme klasörü, profiller, görünüm (tema, vurgu rengi, animasyonlu arka plan). İndirmeler: ilerleme, duraklat / sürdür / iptal, Finder'da göster, boş durum. Hepsi 6 varyantta.

Ayarlar ve indirme alanları gerçek `tower-cli` yüzeyinden alındı (`privacy.default`, `privacy.sites`, `search.engine`, `resource.mode`, `downloads.dir`; indirme durumları ve alanları); yeni özellik uydurulmadı.

## Açık sorular

- Gerçek Liquid Glass'ın macOS'taki en düşük sürümü ve motor görünümünün (CEF) camla birleştirme yolu D3'te doğrulanacak; mockup yalnızca bizim cam yedeğimizi gösterir.
- Animasyonlu bant arka planı için görsel kaynağı (hazır set mi, kullanıcı yüklemesi mi) belirlenmedi; mockup yalnızca renk ışık lekeleri gösterir.
- Mockup'lardaki hareket yalnızca bant kayması, imleç ve anahtar; diğer süreler `tokens.md`'de belirtimdir.
