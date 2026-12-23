import numpy as np


def normalize(image):
    """0 から 1 の範囲にそろえる。"""
    low, high = image.min(), image.max()
    return (image - low) / max(high - low, 1e-6)


print(normalize(np.arange(6)))
