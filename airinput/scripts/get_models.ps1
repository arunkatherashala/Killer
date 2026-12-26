# Downloads the MediaPipe hand ONNX models (from the OpenCV Zoo, Apache-2.0) into ..\models.
$ErrorActionPreference = 'Stop'
$models = Join-Path $PSScriptRoot '..\models'
New-Item -ItemType Directory -Force $models | Out-Null
$base = 'https://github.com/opencv/opencv_zoo/raw/main/models'
foreach ($name in 'palm_detection_mediapipe', 'handpose_estimation_mediapipe') {
    $file = "${name}_2023feb.onnx"
    $target = Join-Path $models $file
    if (Test-Path $target) { Write-Host "have $file"; continue }
    Invoke-WebRequest "$base/$name/$file" -OutFile $target -UseBasicParsing
    # a Git LFS pointer is a ~130 byte text file, not the model
    if ((Get-Item $target).Length -lt 100000) { Remove-Item $target; throw "$file did not download as a model" }
    Write-Host "downloaded $file"
}

# Eye-gaze models (optional: only tools\gaze_calibrate.py and tracker\face_tracker.py use them).
$face = Join-Path $models 'face'
New-Item -ItemType Directory -Force $face | Out-Null
function Get-Model($url, $target, $minBytes) {
    if (Test-Path $target) { Write-Host "have $(Split-Path $target -Leaf)"; return }
    Invoke-WebRequest $url -OutFile $target -UseBasicParsing
    if ((Get-Item $target).Length -lt $minBytes) { Remove-Item $target; throw "$url did not download as a model" }
    Write-Host "downloaded $(Split-Path $target -Leaf)"
}
Get-Model "$base/face_detection_yunet/face_detection_yunet_2023mar.onnx" (Join-Path $face 'face_detection_yunet_2023mar.onnx') 100000
Get-Model 'https://storage.googleapis.com/mediapipe-assets/iris_landmark.tflite' (Join-Path $face 'iris_landmark.tflite') 100000

# The face landmark model (478 points, irises included) is one TFLite file inside MediaPipe's face_landmarker.task, a zip.
$landmarks = Join-Path $face 'task\face_landmarks_detector.tflite'
if (Test-Path $landmarks) {
    Write-Host 'have face_landmarks_detector.tflite'
} else {
    $task = Join-Path $face 'face_landmarker.task'
    Get-Model 'https://storage.googleapis.com/mediapipe-models/face_landmarker/face_landmarker/float16/1/face_landmarker.task' $task 100000
    New-Item -ItemType Directory -Force (Join-Path $face 'task') | Out-Null
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [System.IO.Compression.ZipFile]::OpenRead($task)
    try {
        $entry = $zip.Entries | Where-Object { $_.Name -eq 'face_landmarks_detector.tflite' } | Select-Object -First 1
        if (-not $entry) { throw 'face_landmarker.task has no face_landmarks_detector.tflite' }
        [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $landmarks, $true)
    } finally { $zip.Dispose() }
    Write-Host 'extracted face_landmarks_detector.tflite'
}
