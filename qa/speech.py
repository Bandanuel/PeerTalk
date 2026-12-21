"""Prepare OSR samples or score aligned Rust round trips. pip install pystoi scipy"""
from pathlib import Path
import sys
import numpy as np
from scipy.io import wavfile
from scipy.signal import resample_poly, correlate, correlation_lags
from pystoi import stoi

folder=Path(sys.argv[1])
if sys.argv[2]=="prepare":
    for label,sample in [("female","0010"),("male","0030")]:
        rate,wav=wavfile.read(folder/f"osr{sample}.wav")
        assert rate==8000 and wav.dtype==np.int16 and wav.ndim==1
        signal=resample_poly(wav.astype(float)/32768,6,1)
        signal.astype("<f4").tofile(folder/f"{label}.f32")
    # Chords are a synthetic music regression fixture, not a speech reference.
    t=np.arange(48000*15)/48000
    y=sum(.08*np.sin(2*np.pi*f*t) for f in (110,220,277,330,660,1760,6100,11800))
    (y*(.6+.4*np.cos(3*t))).astype("<f4").tofile(folder/"music.f32")
else:
    for label in ["female","male","music"]:
        ref=np.fromfile(folder/f"{label}.f32",dtype="<f4").astype(float)
        for case in ["clean","loss","noise","echo"]:
            result=np.fromfile(folder/f"{label}-{case}.f32",dtype="<f4").astype(float)
            lags=correlation_lags(len(result),len(ref))
            lag=int(np.argmax(correlate(result,ref,method="fft")[len(ref)-1:len(ref)+9600]))
            y=result[lag:]
            x=ref[:len(y)]
            val=f"STOI {stoi(x,y,48000,extended=False):.3f}" if label!="music" else "generated chords"
            print(label,case,val,"offset_ms",round(lag/48,2),"peak",round(np.abs(y).max(),3),"clips",np.sum(np.abs(y)>=1))
