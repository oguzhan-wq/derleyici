"""Synthetic stock and replenishment for 16 depots × 128 products."""
DAYS = 7


def orders():
    for depot in range(1, 17):
        for item in range(1, 129):
            stock = (depot * 31 + item * 17) % 150
            target = DAYS * (1 + (depot + item) % 11)
            yield depot, item, stock, target, max(0, target - stock)
