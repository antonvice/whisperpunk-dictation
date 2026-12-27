"""Optional loopback transcription. The default native runner never imports this."""
import json
import re
from urllib.parse import urlsplit
from urllib.request import Request
from uuid import uuid4


def local_base(value):
    url = urlsplit(value.strip())
    if (url.scheme != "http" or url.hostname not in ("127.0.0.1", "localhost", "::1")
            or url.username is not None or url.password is not None or url.query or url.fragment):
        raise ValueError("Use an HTTP server on this Mac.")
    host = "[::1]" if url.hostname == "::1" else "127.0.0.1"
    port = f":{url.port}" if url.port is not None else ""
    return f"http://{host}{port}{url.path.rstrip('/')}"


def load(path):
    config = json.loads(path.read_text())
    model = config["model"].strip()
    if not model or len(model) > 256 or re.search(r"[\x00-\x1f]", model):
        raise ValueError("Invalid speech model.")
    return local_base(config["endpoint"]) + "/audio/transcriptions", model


def decode(client, config, audio, locale):
    url, model = config
    boundary = uuid4().hex
    fields = {"model": model, "response_format": "json"}
    if locale:
        fields["language"] = locale
    parts = [f'--{boundary}\r\nContent-Disposition: form-data; name="{k}"\r\n\r\n{v}\r\n'
             for k, v in fields.items()]
    parts.append(f'--{boundary}\r\nContent-Disposition: form-data; name="file"; filename="speech.wav"\r\n'
                 'Content-Type: audio/wav\r\n\r\n')
    body = "".join(parts).encode() + audio + f"\r\n--{boundary}--\r\n".encode()
    request = Request(url, data=body, headers={"Content-Type": "multipart/form-data; boundary=" + boundary})
    with client.open(request, timeout=55) as response:
        result = json.loads(response.read(1024 * 1024))
    if not isinstance(result, dict) or not isinstance(result.get("text"), str):
        raise ValueError("Expected a transcription with a text field.")
    return result
