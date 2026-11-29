class Hs < Formula
  desc "Local time tracking, tasks, and focus sessions for your terminal"
  homepage "https://github.com/trivial-si/hs"
  version "0.2.0"
  license "GPL-3.0-or-later"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/trivial-si/hs/releases/download/v#{version}/hs-v#{version}-macos-aarch64.tar.gz"
      sha256 "b779271894bc70ae1aaa9fe8040a56ec9638573095c6babdf6b87abe5be595a1"
    else
      url "https://github.com/trivial-si/hs/releases/download/v#{version}/hs-v#{version}-macos-x86_64.tar.gz"
      sha256 "83cbde87c4f934e84adb14d91c6e363e3dee171af31474c677a25a5fcebdefcf"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/trivial-si/hs/releases/download/v#{version}/hs-v#{version}-linux-aarch64.tar.gz"
      sha256 "13eaa554af14d6582fdabe8a436cdccda22a2b7461d67392ed1ef1f03cb31e75"
    else
      url "https://github.com/trivial-si/hs/releases/download/v#{version}/hs-v#{version}-linux-x86_64.tar.gz"
      sha256 "47d2070bbbc7629ddf77746c914046f1d57bf1e7b74ce79dc08937f646fdc62b"
    end
  end

  def install
    bin.install "hs"
    bash_completion.install "completions/hs.bash" => "hs"
    zsh_completion.install "completions/_hs"
    fish_completion.install "completions/hs.fish"
    doc.install "NOTICE"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/hs --version")
    db = testpath/"trial.db"
    system bin/"hs", "--db", db, "task", "add", "Test task", "--quadrant", "plan"
    assert_match "Test task", shell_output("#{bin}/hs --db #{db} matrix")
  end
end
