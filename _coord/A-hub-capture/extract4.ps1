$ErrorActionPreference = 'Stop'
$dir = 'E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\_coord\A-hub-capture\assets'
$out = 'E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\_coord\A-hub-capture\extracts'
$f = "$dir\static_useDevice-DCF5R_1-.js"
$text = [System.IO.File]::ReadAllText($f)

function Win($tok, $before, $after, $tag, $max) {
  $sb = New-Object System.Text.StringBuilder
  $idx = 0; $count = 0
  while (($idx = $text.IndexOf($tok, $idx, [System.StringComparison]::Ordinal)) -ge 0 -and $count -lt $max) {
    $s = [Math]::Max(0, $idx - $before)
    $len = [Math]::Min($text.Length - $s, $before + $tok.Length + $after)
    [void]$sb.AppendLine("=== $tag :: '$tok' @ char $idx ===")
    [void]$sb.AppendLine($text.Substring($s, $len))
    [void]$sb.AppendLine()
    $idx += $tok.Length; $count++
  }
  [System.IO.File]::WriteAllText("$out\$tag.txt", $sb.ToString(), [System.Text.Encoding]::UTF8)
  Write-Output "$tag.txt ($($sb.Length) chars, $count hits)"
}

Win 'loadDeviceHid' 100 1600 'ud-loadhid' 4
Win 'wrapWebHid' 200 700 'ud-wrappid' 6
Win 'deviceConnection=' 200 900 'ud-devconn' 6
Win '"updateColors"' 300 700 'ud-updatecolors' 8
Win 'updateDevicesColors' 200 900 'ud-upddevcolors' 6
Win 'new Uint8Array(384' 200 400 'ud-pad384' 8
Win 'new Uint8Array(385' 200 400 'ud-pad385' 8
Win 'Jut=' 50 2600 'ud-jut' 3
Win 'padEnd' 150 250 'ud-padend' 8
