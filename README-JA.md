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
  <a href="README-DE.md">Deutsch</a> | <a href="README.md">English</a> | <a href="README-ES.md">Español</a> | <a href="README-FR.md">Français</a> | <a href="README-PT.md">Português</a> | <a href="README-TR.md">Türkçe</a> | <a href="README-AR.md">العربية</a> | <a href="README-HI.md">हिन्दी</a> | <a href="README-ZH.md">中文</a> | <strong>日本語</strong>
</p>

Space は、コーディングエージェントのためのネイティブなデスクトップコントローラです。日常的に使うエージェント CLI、ツール、プロジェクト、デバイスを 1 つのインターフェースにまとめます。ブラウザのタブに縛られたり、1 社のプロバイダに固定されたりする代わりに、Space は、マシンにすでにインストール済みのコーディングエージェントを Claude Code から Cursor まで操作します。セッション・成果物・設定はすべてあなた自身のハードウェア上に保たれます。

インターフェースの下では、Space は高速なネイティブアプリと本物のエンジンを組み合わせます。セッション、トランスクリプト、ターミナル、ワークスペースの状態を管理するローカルサービスで、アプリから、または MCP クライアントからアクセスできます。Linux、macOS、Windows のすべてをサポートします。

---

### なぜ Space なのか

* **好きなエージェントを持ち込む。** Antigravity、Claude Code、Codex、Cursor、Devin、fx、Grok、Hermes、Muse Code、OpenCode、Pi のすべてが、それぞれのネイティブプロトコルまたは ACP を通じて、単一のインターフェースから操作されます。会話ごとに harness とモデルを選べます。どのエージェントが動いていても、Space がワークフローの一貫性を保ちます。

* **デフォルトでネイティブ。** Space は Rust で書かれ、GPUI で描画されます。GPUI は Zed の土台となっている UI フレームワークで、このプロジェクトに取り込まれ、拡張されています。Electron もブラウザのラッパーもありません。ストリーミング表示されるトランスクリプト、シンタックスハイライト付きの diff、ライブターミナルペインは、長いセッションでも滑らかさを保ちます。

* **ローカルファースト。** セッション、設定、ワークスペースの状態は、あなた自身のデータディレクトリに置かれ、エンジンは同じプロセス内で、アカウントなしで起動します。ネットワークを切り離しても仕事は止まりません。同期は自分で選んで有効にする任意の機能であり、必須の依存ではありません。

* **現場の実務に耐えるつくり。** 実行は永続化されたコマンドキューとクラッシュリカバリジャーナルによって支えられます。中断された会話は、再起動で進捗を失う代わりに、中断したところから再開します。

* **チャットボックスではなく、完全なワークスペース。** 会話の隣に、Space はファイルエクスプローラ、組み込みの PTY ターミナル、Git の変更と diff ビュー、プルリクエストペイン、組み込みブラウザ、そしてアクション・会話・ワークスペースのファイル・ファイルの中身を検索するコマンドパレットを備えています。

* **欲しいときに音声で。** ディクテーションとウィンドウ全体の音声インターフェースはローカルな音声認識モデルで動き、あなたの音声がマシンの外に出る必要はありません。

---

### 対応エージェント

Space は各エージェント CLI と、その CLI が実際に使うプロトコルで通信します：

* **Antigravity**（Google）：ACP で操作します。
* **Claude Code**（Anthropic）：ネイティブのストリーミングプロトコルで操作します。
* **Codex**（OpenAI）：ネイティブの app-server プロトコルで操作します。
* **Cursor**：Cursor Agent SDK を通じて操作します。
* **Devin**（Cognition）：ACP で操作します。
* **fx**（Vercel）：ネイティブの ACP サーバーで操作します。
* **Grok**（xAI）：Grok Build エージェント、ACP で操作します。
* **Hermes**（Nous Research）：ACP で操作します。
* **Muse Code**（Meta）：Muse Session Protocol（MSP）でネイティブに操作します。
* **OpenCode**（SST）：HTTP/SSE サーバープロトコルでネイティブに操作します。
* **Pi**：ネイティブの JSONL-RPC プロトコルで操作します。

各 harness は独立したインストールのまま保たれます。Space はサイドバーで更新の通知を出すだけで、陰で勝手に何かを変えません。入力エリアの harness とモデルの選択肢を使えば、会話ごとにエージェントを切り替えられます。計画は 1 つのモデルで、実装は別のモデルで、という進め方ができます。

---

### 会話

Space はすべてのセッションをローカルに保存するため、開発はひとつのウィンドウの中で終わるのではなく、何日にもわたって進められます。履歴は検索・再開でき、会話の名前を変えたり、元のスレッドを失わずに代替案を調べるためにサイドチャットへフォークしたりできます。下書きは再起動しても生き残ります。

トランスクリプト自体は仮想化され、逐次的にパースされます。Markdown、シンタックスハイライト、LaTeX の数式、折りたたまれたツールグループ、下端に固定されるストリーミング表示は、数千メッセージでも滑らかです。入力エリアの Send/Steer/Stop の流れにより、実行中のターンの後にメッセージを積んでおいたり、実行中のエージェントを訂正で方向転換させたり、そのまま中断したりできます。エージェントがあなたに質問をしたら、回答はその場で完結し、画像や撮ったスクリーンショットを会話の場所へそのまま添付できます。

---

### ワークスペース

Space はプロジェクトを、独立した別プログラムではなく会話の一部として扱います：

* **ファイルペイン**: Git ステータス、リネーム、クイック編集つきのエクスプローラ。
* **ターミナル**: 一定量のリプレイを持つ組み込み PTY タブ、ネイティブ描画。
* **変更**: 左右に並べた diff と Git 変更ビュー、チャットの横に。
* **プルリクエスト**: レビュー・コメント・タスク追跡専用のペイン。
* **ブラウザ**: 作業の隣にある本格的なタブ付き webview。プレビューとドキュメント用。
* **Appshots**: デスクトップの任意のウィンドウをキャプチャして、アプリのアクセシビリティ情報つきで添付します。エージェントがあなたの見ているものを見られます。
* **コマンドパレット**: 1 回のキー操作でアクション、会話、ワークスペースのファイル、ファイルの中身を検索できます。

右側のペインは、会話を見失うことなく、ファイル・diff・ターミナル・サイドチャット・サブエージェントのトランスクリプト・ブラウザを切り替えます。

---

### 音声

ディクテーションとウィンドウ全体の音声インターフェースは、ローカルの音声認識モデルで動きます。あなたが話すと Space が入力し、字幕とライブ転写も同じインターフェースに表示されます。音声はマシンから決して出て行きません。

---

### MCP

`space mcp` は、エンジンのローカル API を中継する Model Context Protocol stdio サーバーを動かし、外部ツールや他のエージェントが標準化されたインターフェース経由であなたの Space セッションを操作できるようにします。

---

### セキュリティ

脆弱性を見つけた場合は、公開 issue ではなく非公開で報告してください。報告の流れと連絡先は [SECURITY.md](./SECURITY.md) にあります。

---

### コントリビュート

Space はオープンに開発されており、コントリビューションを歓迎します。新しいエージェント CLI 向けの harness ドライバ、トランスクリプトとターミナルの修正、パッケージング、ドキュメント、すべて歓迎します。小さく焦点を絞ったプルリクエストがいちばんレビューしやすいです。

大きな変更を始める前に、[コントリビューションガイド](./CONTRIBUTING.md)を読み、issue を開いて方向性を議論してください。プロジェクトが重視するローカルファーストとネイティブデスクトップの方針に沿わせるためです。参加するすべての人は[行動規範](./CODE_OF_CONDUCT.md)の遵守に同意するものとします。

---

### スポンサー

Space は小さなチームによって開発・維持されています。スポンサーシップがそれを支えます。ネイティブエンジンとより多くのエージェント harness の開発資金になるからです。Space がチームの時間を節約しているなら、スポンサーになるために [space@pentomake.com](mailto:space@pentomake.com) までご連絡ください。

---

### ライセンス

Space は [GPL-3.0 ライセンス](./LICENSE.md) のもとで公開されています。
