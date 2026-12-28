# Has Windows speak a sentence into a file, for the test of automatic volume.
# usage: powershell -File tools/speech.ps1 <output.wav>
param([Parameter(Mandatory)][string]$Path)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Speech
$format = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(48000, 'Sixteen', 'Mono')
$voice = New-Object System.Speech.Synthesis.SpeechSynthesizer
$voice.SetOutputToWaveFile($Path, $format)
$voice.Speak('Alpha two, this is alpha one. We have contact at the tree line, two hundred metres, bearing zero four five. Hold your fire until I give the word.')
$voice.Dispose()
