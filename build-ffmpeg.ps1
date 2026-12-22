# PowerShell 7, Git for Windows, WinLibs UCRT (gcc, nasm, pkgconf, strip).
param(
    [string]$MinGW = "$env:LOCALAPPDATA\trackcut-tools\mingw64\bin",
    [string]$Bash = "$env:ProgramFiles\Git\bin\bash.exe",
    [ValidateRange(1,64)][int]$Jobs = 8,
    [switch]$StageOnly
)
$ErrorActionPreference = "Stop"
$work = Join-Path $PSScriptRoot "target\fflight"
New-Item -ItemType Directory -Force -Path $work | Out-Null
$tar = "$env:SystemRoot\System32\tar.exe"

function Expand-CheckedPackage([string]$Url, [string]$Name, [string]$Sha256, [string[]]$Members = @()) {
    if (!(Test-Path -LiteralPath $Name)) {
        & curl.exe --fail --silent --show-error --location --retry 2 $Url -o "$Name.tmp"
        if ($LASTEXITCODE) { throw "Download failed: $Name" }
        Move-Item -LiteralPath "$Name.tmp" -Destination $Name
    }
    if ((Get-FileHash -LiteralPath $Name).Hash -ne $Sha256) { throw "SHA256 mismatch: $Name" }
    & $tar -xf $Name @Members
    if ($LASTEXITCODE) { throw "Extraction failed: $Name" }
}

Push-Location $work
$previousMinGW = $env:FFMINGW
try {
    if (!$StageOnly) {
        $env:FFMINGW = (Resolve-Path -LiteralPath $MinGW).Path
        Expand-CheckedPackage "https://ffmpeg.org/releases/ffmpeg-9.1.tar.xz" "source.tar.xz" "1A4D394AE63D190A526CD052EB4415C156B5C5E2DF37EFAB41A7DE0B8FDE2433"
        Expand-CheckedPackage "https://repo.msys2.org/msys/x86_64/make-4.4.1-3-x86_64.pkg.tar.zst" "make.zst" "AF0BDBA17F06FE037F0194069ADAA31A8FE45F1A11381501896AEA1FAE37BD5D" @("usr/bin/make.exe")
        $packages = @{
            "mingw-w64-ucrt-x86_64-bzip2-1.0.8-4-any.pkg.tar.zst" = "f03a2174034ddd2d96cecd34f617c5f8e2ef86c812b8d2bb3b8875257f2c8bfa"
            "mingw-w64-ucrt-x86_64-dav1d-1.5.5-1-any.pkg.tar.zst" = "9c52b6d0beb6f1b82107be11d7f98be5b8132b00c787949eba59d5cddc415b84"
            "mingw-w64-ucrt-x86_64-libiconv-1.19.1-1-any.pkg.tar.zst" = "8a45dc317a285a036bddd79e01505d67b79e44ff49fc3f6e7177a5ea98d098cf"
            "mingw-w64-ucrt-x86_64-libwinpthread-14.0.0.r777.g38da246f8-2-any.pkg.tar.zst" = "521ff237e112e56378d0a29457e88dabdccc1d8d1718d26cd813ab22e25ea875"
            "mingw-w64-ucrt-x86_64-libx264-0.165.r3222.b35605a-3-any.pkg.tar.zst" = "10d3817153fc05832643ebc5da9aec940b4ae2d9dadb6643ac3c282985880434"
            "mingw-w64-ucrt-x86_64-xz-5.8.5-1-any.pkg.tar.zst" = "7e4c5483916e2e8419c0804a570ddc1cf1e437f4ec88e245d8c4ebad8e30102d"
            "mingw-w64-ucrt-x86_64-zlib-1.4-3-any.pkg.tar.zst" = "6fdf77245cf360cb487e5494178092fc6108fdc6271f8c058af84cf679be9356"
        }
        foreach ($name in $packages.Keys) {
            Expand-CheckedPackage "https://repo.msys2.org/mingw/ucrt64/$name" $name $packages[$name]
        }
        $build = @'
set -eu
export PATH="$PWD/usr/bin:$(cygpath -u "$FFMINGW"):$PWD/ucrt64/bin:/usr/bin:$PATH"
export PKG_CONFIG_PATH="$(cygpath -m "$PWD/ucrt64/lib/pkgconfig")"
prefix=$(cygpath -m "$PWD/ucrt64")
cd ffmpeg-9.1
./configure --arch=x86_64 \
  --target-os=mingw32 \
  --enable-shared \
  --disable-static \
  --disable-debug \
  --disable-doc \
  --disable-ffplay \
  --enable-gpl \
  --enable-version3 \
  --enable-libdav1d \
  --enable-libx264 \
  --enable-zlib \
  --enable-bzlib \
  --enable-lzma \
  --enable-iconv \
  --pkg-config=pkgconf \
  --extra-cflags="-I$prefix/include" \
  --extra-ldflags="-L$prefix/lib" \
  --disable-autodetect \
  --enable-d3d11va \
  --enable-w32threads \
  --disable-encoders \
  --enable-encoder=rawvideo,pcm_s16le,movtext,aac,libx264,flac,ac3,srt,ass \
  --disable-filters \
  --enable-filter=scale,fps,format,aformat,aresample,atempo,adelay,amix,volume,anull,null,trim,atrim,transpose,hflip,vflip,testsrc2,sine,anoisesrc,asetpts,setpts,split,asplit,pan,rotate,buffer,buffersink,abuffer,abuffersink \
  --disable-network \
  --extra-version=TrackCut
# WinLibs already provides the Windows manifest. Supply version metadata instead.
if test -f "$(gcc -print-file-name=default-manifest.o)"; then
    cat > fftools/fftoolsres.rc <<EOF
#include <windows.h>
1 VERSIONINFO
FILEVERSION 9,1,0,0
PRODUCTVERSION 9,1,0,0
FILETYPE VFT_APP
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "ProductName", "FFmpeg"
      VALUE "FileVersion", "9.1-TrackCut"
      VALUE "ProductVersion", "9.1-TrackCut"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
EOF
fi
make -j"$1" EXTRALIBS=-liconv ffmpeg.exe ffprobe.exe
'@
        & $Bash -c ($build.Replace([string][char]13,'')) build $Jobs
        if ($LASTEXITCODE) { throw "FFmpeg build failed" }
    }
    $bin = New-Item -ItemType Directory -Force -Path "runtime\bin"
    $licenses = New-Item -ItemType Directory -Force -Path "runtime\licenses"
    Copy-Item "ffmpeg-9.1\COPYING.GPLv3" "runtime\LICENSE.txt"
    Copy-Item "ffmpeg-9.1\COPYING.GPLv2" "$licenses\x264-GPLv2.txt"
    Copy-Item "ucrt64\share\licenses\*" $licenses -Recurse -Force
    Copy-Item $PSCommandPath "$licenses\build-ffmpeg.ps1.txt"
    Copy-Item "ffmpeg-9.1\ffmpeg.exe","ffmpeg-9.1\ffprobe.exe" $bin
    foreach ($lib in 'avcodec','avformat','avfilter','avutil','avdevice','swscale','swresample') {
        $dll = Get-Item "ffmpeg-9.1\lib$lib\$lib-*.dll"
        if (!$dll) { throw "Missing DLL: $lib" }
        & "$MinGW\strip.exe" --strip-unneeded -o "$bin\$($dll.Name)" $dll.FullName
        if ($LASTEXITCODE) { throw "strip failed: $lib" }
    }
    foreach ($dll in 'libbz2-1','libdav1d-7','libiconv-2','liblzma-5','libwinpthread-1','libx264-165','libz-1') {
        Copy-Item "ucrt64\bin\$dll.dll" $bin
    }
    Copy-Item "$MinGW\libgcc_s_seh-1.dll" $bin
    foreach ($program in 'ffmpeg','ffprobe') {
        $version = & "$bin\$program.exe" -version
        $version | Select-Object -First 1
        if ($LASTEXITCODE) { throw "Cannot start $program" }
    }
    if ((& "$bin\ffmpeg.exe" -hide_banner -hwaccels) -notcontains 'd3d11va') {
        throw 'Missing D3D11VA support in Lite'
    }
} finally {
    $env:FFMINGW = $previousMinGW
    Pop-Location
}
