$ErrorActionPreference = 'Stop'
$dir = 'E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\_coord\A-hub-capture\assets'
$out = 'E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\_coord\A-hub-capture\extracts'
New-Item -ItemType Directory -Force -Path $out | Out-Null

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

Extract "$dir\static_useDevice-DCF5R_1-.js" @('getRGBCommands','buildPacket','resolveProtocol','lightsPerPacket') 300 2200 'useDevice-rgb' 8
Extract "$dir\static_useDevice-DCF5R_1-.js" @('productId:4774') 200 1500 'useDevice-pid4774' 6
Extract "$dir\static_useDevice-DCF5R_1-.js" @('rhythm','Rhythm','midi','Midi','musicMode','MusicMode') 200 600 'useDevice-music' 6
Extract "$dir\static_bykb-keyboard-controller-Cl-Xre4p.js" @('sendReport','sendFeatureReport','RGB888','setLight','Light','rgb') 250 800 'bykb-controller' 10
Extract "$dir\static_via-ZhOleEeI.js" @('sendReport','sendFeatureReport','0x20','command','384') 200 600 'via-chunk' 8
