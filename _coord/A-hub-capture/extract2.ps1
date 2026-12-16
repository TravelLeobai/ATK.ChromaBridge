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
Extract $f @('setCustomMainLight') 300 1800 'ud-custommain' 10
Extract $f @('getRGBCommendIds(') 400 700 'ud-rgbcalls' 14
Extract $f @('sendReport') 350 350 'ud-sendreport' 50
Extract $f @('MusicRhythm','musicRhythm') 250 700 'ud-rhythm' 12
Extract $f @('384','385') 150 250 'ud-384' 24
