#!/usr/bin/env bash
# Builds larger synthetic images (smooth waves under a little pseudo-random
# texture) in the layouts the decoder tests need. Needs libjpeg-turbo's cjpeg
# and ImageMagick, which writes the CMYK files.
set -euo pipefail
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# pattern <file> <width> <height> <P5|P6>
pattern() {
  perl -e '
  my ($file, $w, $h, $kind) = @ARGV;
  my $s = 12345;
  open my $f, ">", $file or die; binmode $f;
  print $f "$kind\n$w $h\n255\n";
  for my $y (0 .. $h - 1) {
    for my $x (0 .. $w - 1) {
      $s = ($s * 1103515245 + 12345) % 2147483648;
      my $n = ($s >> 16) % 12;
      my $r = int(120 + 100 * sin($x / 23) + $n);
      my $g = int(120 + 100 * cos($y / 17) + $n);
      my $b = int(120 + 100 * sin(($x + $y) / 31) + $n);
      print $f $kind eq "P6" ? pack("C3", $r, $g, $b) : pack("C", $r);
    }
  }
' "$@"
}

# marker <in> <out> <from> <to>: change the first marker FF <from> to FF <to>.
marker() {
  perl -e '
  my ($in, $out, $from, $to) = @ARGV;
  local $/; open my $i, "<", $in or die; binmode $i; my $d = <$i>;
  my $at = index($d, "\xff" . chr(hex $from)); die if $at < 0;
  substr($d, $at + 1, 1) = chr(hex $to);
  open my $o, ">", $out or die; binmode $o; print $o $d;
' "$@"
}

pattern "$tmp/a.ppm" 388 477 P6
pattern "$tmp/b.ppm" 200 150 P6
pattern "$tmp/c.ppm" 32 32 P6
pattern "$tmp/e.ppm" 200 144 P6
pattern "$tmp/f.ppm" 320 240 P6
pattern "$tmp/g.ppm" 533 800 P6
pattern "$tmp/grey.pgm" 300 225 P5
cat > "$tmp/seq.scans" <<'S'
0: 0 63 0 0;
1: 0 63 0 0;
2: 0 63 0 0;
S

cjpeg -quality 85 -sample 2x2 "$tmp/a.ppm" > baseline_420_388x477.jpg
cjpeg -quality 85 -sample 1x1 "$tmp/b.ppm" > baseline_444_200x150.jpg
cjpeg -quality 85 -sample 2x1 "$tmp/b.ppm" > baseline_422_200x150.jpg
cjpeg -quality 85 -sample 1x2 "$tmp/e.ppm" > baseline_440_200x144.jpg
cjpeg -quality 85 -sample 4x2 "$tmp/b.ppm" > baseline_4x2_200x150.jpg
cjpeg -quality 85 -sample 2x2,1x2,1x2 -restart 4B "$tmp/b.ppm" > baseline_2x2_1x2_200x150.jpg
cjpeg -quality 85 -progressive -sample 2x2 "$tmp/f.ppm" > progressive_420_320x240.jpg
cjpeg -quality 50 -progressive -sample 2x2,2x1,1x1 "$tmp/g.ppm" > progressive_mixed_533x800.jpg
# One component with sampling factors above one.
cjpeg -quality 85 -progressive -grayscale -sample 2x2 "$tmp/grey.pgm" > progressive_grey_2x2_300x225.jpg

magick "$tmp/b.ppm" -colorspace CMYK -quality 85 -sampling-factor 1x1 "$tmp/ycck.jpg"
jpegtran -copy all -restart 10B "$tmp/ycck.jpg" > ycck_200x150.jpg
jpegtran -copy all -progressive "$tmp/ycck.jpg" > ycck_progressive_200x150.jpg
# The same components, declared CMYK: the last byte of the Adobe segment is
# the colour transform.
cmyk() {
  perl -e '
  local $/; binmode STDIN; my $d = <STDIN>;
  my $at = index($d, "\xff\xee\0\x0eAdobe"); die if $at < 0;
  substr($d, $at + 15, 1) = "\0";
  binmode STDOUT; print $d;
'
}
cmyk < ycck_200x150.jpg > cmyk_200x150.jpg
magick "$tmp/c.ppm" -colorspace CMYK -quality 85 -sampling-factor 1x1 "$tmp/ycck32.jpg"
cmyk < "$tmp/ycck32.jpg" > cmyk_32x32.jpg
cjpeg -quality 90 -sample 1x1 "$tmp/c.ppm" > ycbcr_32x32.jpg

# RGB components, marked by an Adobe segment.
cjpeg -quality 90 -rgb -scans "$tmp/seq.scans" "$tmp/c.ppm" > rgb_scans_32x32.jpg
cjpeg -quality 90 -rgb "$tmp/c.ppm" > rgb_32x32.jpg
marker rgb_scans_32x32.jpg rgb_scans_extended_32x32.jpg c0 c1
marker rgb_32x32.jpg rgb_extended_32x32.jpg c0 c1
cjpeg -quality 90 -rgb -progressive "$tmp/c.ppm" > rgb_progressive_32x32.jpg
cat > "$tmp/prog.scans" <<'S'
0: 0 0 0 0;
1: 0 0 0 0;
2: 0 0 0 0;
0: 1 63 0 0;
1: 1 63 0 0;
2: 1 63 0 0;
S
cjpeg -quality 90 -rgb -scans "$tmp/prog.scans" "$tmp/c.ppm" > rgb_scans_progressive_32x32.jpg

# One component with an Adobe segment that states no colour transform.
pattern "$tmp/d.pgm" 64 48 P5
cjpeg -quality 85 -grayscale -sample 2x2 "$tmp/d.pgm" | perl -e '
  local $/; binmode STDIN; my $d = <STDIN>;
  substr($d, 2, 0) = "\xff\xee\0\x0eAdobe\0\x64\0\0\0\0\0";
  binmode STDOUT; print $d;
' > grey_adobe_2x2_64x48.jpg

# The height after the first scan: zero in the frame header, then a DNL
# segment before the end of the image.
perl -e '
  local $/; binmode STDIN; my $d = <STDIN>;
  my $sof = index($d, "\xff\xc0"); die if $sof < 0;
  my $height = substr($d, $sof + 5, 2);
  substr($d, $sof + 5, 2) = "\0\0";
  substr($d, -2, 0) = "\xff\xdc\0\4" . $height;
  binmode STDOUT; print $d;
' < baseline_422_200x150.jpg > dnl_422_200x150.jpg
