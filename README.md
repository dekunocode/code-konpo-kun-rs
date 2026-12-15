# コード梱包くん（Rust + GPUI）

プロジェクト内のソースコードをまとめ、AIチャットに渡しやすいテキストとして出力する Windows 向けデスクトップアプリです。C# / WPF 版とは別の Rust 実装です。

C# / WPF 版: [dekunocode/code-konpo-kun](https://github.com/dekunocode/code-konpo-kun)

## 画面

![コード梱包くん（Rust版）の画面](assets/screenshot.png)

## 主な機能

- 複数のフォルダを追加し、フォルダ構成とソースコードをまとめて出力
- C#、VB.NET、VB6、Python、Java、Go、C/C++ のプロジェクトを判定
- `bin`、`obj`、`.git`、`target` などの生成物を除外し、ツリーや一覧から対象ファイルを選択
- API キーやパスワードらしい文字列のマスク、機密ファイルの除外
- コメントや `#region` の除去、行番号の付加などの出力設定
- Markdown / プレーンテキストでの生成、プレビュー、クリップボードへのコピー、ファイル保存
- 推定トークン数の上限に応じた分割保存
- UTF-8 と Shift-JIS のソースコードを読み込み
- C# / WPF 版と `%LOCALAPPDATA%\Project2Prompt\settings.json` の設定を共有

## ダウンロードと使い方

配布ビルドは [Releases](../../releases) から取得できます。リリースがまだない場合は、下記の手順でソースからビルドしてください。

1. 「追加」を押すか、フォルダをウィンドウにドラッグ＆ドロップします。
2. 必要に応じて、ツリーやファイル一覧で対象を選びます。
3. 「生成」でプレビューを作成します。
4. 「コピー」または「保存」で出力します。

## 注意

- 秘密情報の検出は一般的なパターンを対象としており、完全ではありません。出力を共有する前に、プレビューを確認してください。
- 推定トークン数は文字数から計算した目安です。実際のトークン数は利用する AI によって異なります。
- 本アプリはソースコードを読み取り、選択した方法で出力します。外部サービスへ送信する前に、出力内容を確認してください。

## ソースからビルド

Windows、Rust stable toolchain、Visual Studio Build Tools（MSVC C++ ビルドツールと Windows SDK）が必要です。

```powershell
cargo test --locked
cargo build --release
```

実行ファイルは `target\release\code-konpo-kun.exe` に生成されます。

## ライセンス

本アプリケーションは [MIT License](LICENSE) の下で公開しています。依存クレートのライセンス本文と対象クレート一覧は [THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md) を参照してください。

依存関係を変更したときは、`cargo-about` で通知ファイルを再生成してください。

```powershell
cargo install cargo-about --locked --features cli
cargo about generate --config about.toml --target x86_64-pc-windows-msvc --fail about.hbs --output-file THIRD-PARTY-LICENSES.md
```
