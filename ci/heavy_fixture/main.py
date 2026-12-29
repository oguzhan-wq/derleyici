"""Standalone, synthetic energy-report desktop workload (no private data)."""
import json
import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt
import numpy as np
import pandas as pd
from policy import FACTOR

samples = np.arange(4096, dtype=np.int64)
power = (samples * 17 % 101) * FACTOR
frame = pd.DataFrame({"sector": samples % 4, "power": power})
summary = frame.groupby("sector", sort=True)["power"].sum()
spectrum = np.abs(np.fft.rfft(power))
fig, ax = plt.subplots(figsize=(8, 4))
ax.plot(spectrum[:32], color="#176e66")
ax.set(xlabel="Band", ylabel="Power", title="Synthetic energy report")
fig.savefig("enerji.png", dpi=100)
plt.close(fig)
print(json.dumps({"rows":len(frame), "total":int(summary.sum()),
                  "factor":FACTOR, "bands":len(spectrum)}))
