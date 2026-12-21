set -eu
base=$PWD
mkdir -p ~/.cache/whim2
cd ~/.cache/whim2
get() {
  test -f "$1" || curl -fsSL --retry 3 "$2" -o "$1"
  echo "$3  $1" | sha256sum -c -
}
get llama.tgz https://github.com/ggml-org/llama.cpp/releases/download/b13521/llama-b13521-bin-ubuntu-x64.tar.gz aa923f159b97a547a9a7da70fe918752b450c7f87e1e602587395355673d353c
tar xf llama.tgz
get loop.tgz https://github.com/soketlabs/loop/releases/download/v0.7.2/loop-x86_64-unknown-linux-gnu.tar.gz cec3c020f139f88403d14770d1ff9b5b1846fb007c249b012118b6f1899c33d4
tar xf loop.tgz
get node.tar.xz https://nodejs.org/dist/v24.13.0/node-v24.13.0-linux-x64.tar.xz e798599612f4bb71333a3397ab0d095fd62214e115aea45aa858a145fc72d67e
tar xf node.tar.xz
export PATH="$PWD/node-v24.13.0-linux-x64/bin:/usr/bin:/bin"
npm install --ignore-scripts --no-audit --no-fund --save-exact @opencode/cli-linux-x64@2.6.4 @earendil-works/pi-coding-agent@1.10.0
ls; ls node_modules/@opencode/cli-linux-x64/bin
./llama-b13521/llama-server --version
