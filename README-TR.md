<p align="center">
  <a href="https://space.pentomake.com">
    <picture>
      <img src="docs\media\readme\space.png" alt="Space">
    </picture>
  </a>
</p>

<p align="center">
  <a href="https://github.com/pentomake/space/blob/main/LICENSE.md">
    <img src="https://img.shields.io/github/license/pentomake/space?style=for-the-badge&color=red" alt="License">
  </a>
  <a href="https://github.com/pentomake/space/releases">
    <img src="https://img.shields.io/github/v/release/pentomake/space?style=for-the-badge&color=green" alt="Latest Release">
  </a>
  <a href="https://github.com/pentomake/space/blob/main/Cargo.toml">
    <img src="https://img.shields.io/badge/dynamic/toml?url=https%3A%2F%2Fraw.githubusercontent.com%2Fpentomake%2Fspace%2Fmain%2FCargo.toml&query=%24.workspace.package.edition&label=Rust&style=for-the-badge&color=blue" alt="Rust Edition">
  </a>
  <br>
  <a href="README-DE.md">Deutsch</a> | <a href="README.md">English</a> | <a href="README-ES.md">Español</a> | <a href="README-FR.md">Français</a> | <a href="README-PT.md">Português</a> | <strong>Türkçe</strong> | <a href="README-AR.md">العربية</a> | <a href="README-HI.md">हिन्दी</a> | <a href="README-ZH.md">中文</a> | <a href="README-JA.md">日本語</a>
</p>

Space, kodlama ajanları için native bir masaüstü denetleyicisidir: her gün birlikte çalıştığınız ajan CLI'larını, araçları, projeleri ve cihazları tek bir arayüzde birleştirir. Sizi bir tarayıcı sekmesine hapsetmek ya da tek bir sağlayıcıya kilitlemek yerine Space, makinelerinizde zaten kurulu olan kodlama ajanlarını, Claude Code'dan Cursor'a kadar sürer; her oturum, üretilen her çıktı ve her ayar kendi donanımınızda kalır.

Arayüzün arkasında Space, hızlı ve native bir masaüstü uygulamasını gerçek bir motorla eşleştirir: oturumları, transkriptleri, terminalleri ve çalışma alanı durumunu yöneten, uygulamadan ya da bir MCP istemcisinden erişilebilen yerel bir servis. Linux, macOS ve Windows desteklenir.

---

### Neden Space

* **Kendi ajanınızı getirin.** Antigravity, Claude Code, Codex, Cursor, Devin, fx, Grok, Hermes, Muse Code, OpenCode ve Pi'nin tamamı, kendi protokolleriyle veya ACP aracılığıyla tek bir arayüz üzerinden sürülür. Her konuşmada hangi harness ve modeli kullanacağınıza siz karar verirsiniz; Space, arkasında hangi ajan olursa olsun çalışma akışını tutarlı tutar.

* **Varsayılan olarak native.** Space, Rust ile yazılmıştır ve GPUI ile çizilir; GPUI, Zed'in temelini oluşturan arayüz çerçevesidir ve bu projede vendor edilip genişletilmiştir. Electron yok, tarayıcı sarmalayıcısı yok: akış halindeki transkriptler, sözdizimi renklendirmeli diff'ler ve canlı terminal panelleri uzun oturumlarda bile akıcılığını korur.

* **Yerel öncelikli.** Oturumlar, ayarlar ve çalışma alanı durumu, kendi veri dizininiz altında, diskte tutulur; motor, bir hesap gerektirmeden süreç içinde başlar. Ağ bağlantısını kesmek işinizi durdurmaz. Senkronizasyon, dahil olmayı seçebileceğiniz bir özelliktir; bir bağımlılık değildir.

* **Gerçek iş yüklerine dayanacak şekilde inşa edildi.** Çalıştırmalar, dayanıklı bir komut kuyruğu ve çökme kurtarma günlüğü üzerinden ilerler; böylece yarıda kesilen bir konuşma, yeniden başlatma yüzünden ilerlemeyi kaybetmek yerine kaldığı yerden devam eder.

* **Bir sohbet kutusu değil, tam bir çalışma alanı.** Konuşmanın yanı sıra Space şunları sunar: dosya gezgini, gömülü bir PTY terminali, git değişiklikleri ve diff görünümleri, bir pull request paneli, gömülü bir tarayıcı ve son olarak eylemleri, konuşmaları, çalışma alanı dosyalarını ve dosya içeriğini arayan tek bir komut paleti.

* **Ses, istediğinizde.** Sesle yazma ve tam ekran ses sahnesi, konuşmayı metne çeviren yerel bir modelle çalışır; böylece sesiniz makineden hiçbir zaman çıkmak zorunda kalmaz.

---

### Desteklenen Ajanlar

Space, her ajan CLI'sıyla, o CLI'ın gerçekte konuştuğu protokol üzerinden konuşur:

* **Antigravity** (Google): ACP üzerinden sürülür.
* **Claude Code** (Anthropic): kendi akış protokolü üzerinden sürülür.
* **Codex** (OpenAI): kendi uygulama sunucusu protokolü üzerinden sürülür.
* **Cursor**: Cursor Agent SDK üzerinden sürülür.
* **Devin** (Cognition): ACP üzerinden sürülür.
* **fx** (Vercel): kendi ACP sunucusu üzerinden sürülür.
* **Grok** (xAI): Grok Build ajanı, ACP üzerinden sürülür.
* **Hermes** (Nous Research): ACP üzerinden sürülür.
* **Muse Code** (Meta): Muse Session Protocol (MSP) üzerinden doğrudan sürülür.
* **OpenCode** (SST): kendi HTTP/SSE sunucu protokolü üzerinden doğrudan sürülür.
* **Pi**: kendi JSONL RPC protokolü üzerinden sürülür.

Her harness bağımsız bir kurulum olarak kalır: Space, güncelleme bildirimlerini kenar çubuğunda gösterir ve sizden habersiz hiçbir şeyi değiştirmez; yazma alanındaki harness ve model seçici, konuşma başına ajan değiştirmenizi sağlar. Böylece planlama bir modelle, uygulama başka bir modelle yürütülebilir.

---

### Konuşmalar

Space, her oturumu yerel olarak saklar; böylece geliştirme, tek bir pencerede sona ermek yerine günler boyunca sürebilir. Geçmiş aranabilir ve kaldığı yerden sürdürülebilir; konuşmalar yeniden adlandırılabilir ya da orijinal sohbeti kaybetmeden bir alternatifi keşfetmek için yan sohbetlere dallandırılabilir; taslaklar yeniden başlatmalardan sonra da korunur.

Transkriptin kendisi sanallaştırılır ve artımlı olarak ayrıştırılır; Markdown, sözdizimi renklendirmesi, LaTeX matematiği, katlanmış araç grupları ve en alta sabitlenen akış sayesinde binlerce iletide bile akıcı kalır. Yazma alanının Send/Steer/Stop akışı, süren bir turun ardına ileti kuyruğa almanızı, ajanı iş sürerken bir düzeltmeyle yeniden yönlendirmenizi ya da onu doğrudan kesintiye uğratmanızı sağlar. Bir ajan size soru sorduğunda yanıt, konuşmanın içinde verilir; görseller veya yakalanan ekran görüntüleri doğrudan konuşmanın bulunduğu yere eklenebilir.

---

### Çalışma Alanı

Space, projeyi ayrı bir uygulama olarak değil, konuşmanın bir parçası olarak ele alır:

* **Dosyalar paneli**: git durumunu, yeniden adlandırmaları ve hızlı düzenlemeleri gösteren dosya gezgini.
* **Terminal**: sınırlı geri oynatma özelliğiyle gömülü PTY sekmeleri; native olarak çizilir.
* **Değişiklikler**: sohbetin yanında yan yana diff'ler ve git değişiklikleri görünümü.
* **Pull request'ler**: inceleme, yorum ve yapılacaklar takibi için ayrılmış bir panel.
* **Tarayıcı**: işin yanında gerçek, sekmeli bir webview; önizlemeler ve dokümanlar için.
* **Appshots**: masaüstünüzdeki herhangi bir pencereyi yakalar ve yakalanan uygulamanın erişilebilirlik bağlamıyla birlikte ekler; böylece ajan sizin gördüğünüzü görür.
* **Komut paleti**: tek bir tuş vuruşuyla eylemleri, konuşmaları, çalışma alanı dosyalarını ve dosya içeriğini arar.

Sağ panel, konuşmayı görüş alanından çıkarmadan dosyalar, diff'ler, terminaller, yan sohbetler, alt ajan transkriptleri ve tarayıcı arasında geçiş yapar.

---

### Ses

Sesle yazma ve tam ekran ses sahnesi, konuşmayı metne çeviren yerel bir modelle çalışır: siz konuşursunuz, Space yazar; altyazılar ve canlı transkripsiyon aynı arayüzde görüntülenir. Sesiniz makineden asla çıkmaz.

---

### MCP

`space mcp`, motorun yerel API'sine vekâlet eden bir Model Context Protocol stdio sunucusu çalıştırır; böylece dış araçlar ve diğer ajanlar, Space oturumlarınızı standartlaştırılmış bir arayüz üzerinden sürebilir.

---

### Güvenlik

Bir güvenlik açığı mı buldunuz? Lütfen herkese açık bir sorun kaydı açmak yerine özel olarak bildirin; bildirim süreci ve iletişim ayrıntıları [SECURITY.md](./SECURITY.md) dosyasında yer alır.

---

### Katkıda Bulunma

Space, açık bir geliştirme süreciyle ilerler ve katkılar memnuniyetle karşılanır. Daha fazla ajan CLI'sı için harness sürücüleri, transkript ve terminaldeki düzeltmeler, paketleme ve dokümantasyon; bunların hepsi yararlıdır. Daha küçük ve odaklı pull request'ler, incelemesi en kolay olanlardır.

Büyük bir değişikliğe başlamadan önce [katkı kılavuzunu](./CONTRIBUTING.md) okuyun ve çalışmanın, projenin yerel öncelikli ve native masaüstü odağıyla tutarlı kalması için bir sorun kaydı açarak yönü tartışın. Katılan herkes, [Davranış Kuralları](./CODE_OF_CONDUCT.md)'na uymayı kabul eder.

---

### Sponsor

Space, küçük bir ekip tarafından geliştirilir ve sürdürülür. Sponsorluk bu düzeni korur; native motorun ve daha fazla ajan harness'ının geliştirilmesini finanse eder. Space ekibinize zaman kazandırıyorsa, sponsor olmak için [space@pentomake.com](mailto:space@pentomake.com) üzerinden ekibimize ulaşın.

---

### Lisans

Space, [GPL-3.0 lisansı](./LICENSE.md) altında lisanslanmıştır.
