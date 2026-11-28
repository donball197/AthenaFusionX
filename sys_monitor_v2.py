import json
import os


def get_metrics():
    return {"load_avg": os.getloadavg()}


if __name__ == "__main__":
    print(json.dumps(get_metrics()))
