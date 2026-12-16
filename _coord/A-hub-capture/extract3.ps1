$ErrorActionPreference = 'Stop'
$dir = 'E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\_coord\A-hub-capture\assets'
$out = 'E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\_coord\A-hub-capture\extracts'

function Extract($file, $tokens, $before, $after, $tag, $maxPerToken) {
  $text = [System.IO.File]::ReadAllText($file)
  $sb = New-Object System.Text.StringBuilder
  foreach ($tok in $tokens) {
    $idx = 0; $count = 0
    while (($idx = $text.IndexOf($tok, $idx, [System.StringComparison]::Ordinal)) -ge 0 -and $count -lt $maxPerToken) {
      $s = [Math]::Max(0, $idx - $before)
      $len = [Math]::Min($text.Length - $s, $before + $tok.Length + $after)
      [void]$sb.AppendLine("=== $tag :: '$tok' @ char $idx ===")
      [void]$sb.AppendLine($text.Substring($s, $len))
      [void]$sb.AppendLine()
      $idx += $tok.Length; $count++
    }
  }
  [System.IO.File]::WriteAllText("$out\$tag.txt", $sb.ToString(), [System.Text.Encoding]::UTF8)
  Write-Output "$tag.txt written ($($sb.Length) chars)"
}

$f = "$dir\static_useDevice-DCF5R_1-.js"
Extract $f @('writeColors') 200 1400 'ud-writecolors' 8
Extract $f @('handleMusicData','musicRhythm_reporting','function act(','act=') 400 1200 'ud-musicpath' 10
Extract $f @('52339') 300 900 'ud-localservice' 6

# full gut object (PID 4774 device definition)
$text = [System.IO.File]::ReadAllText($f)
$i = $text.IndexOf('gut={type:"BITYUAN"')
if ($i -ge 0) {
  $len = [Math]::Min(16000, $text.Length - $i)
  [System.IO.File]::WriteAllText("$out\gut-full.txt", $text.Substring($i, $len), [System.Text.Encoding]::UTF8)
  Write-Output "gut-full.txt written ($len chars from $i)"
}
$j = $text.IndexOf('Tct={type:"BITYUAN"')
if ($j -ge 0) {
  $len = [Math]::Min(16000, $text.Length - $j)
  [System.IO.File]::WriteAllText("$out\Tct-full.txt", $text.Substring($j, $len), [System.Text.Encoding]::UTF8)
  Write-Output "Tct-full.txt written ($len chars from $j)"
}
