"""Run once with Selflayer's runtime Python with huggingface_hub installed.
Resolves fixed revisions in the shared Hugging Face cache and links Selflayer's model paths.
"""
from pathlib import Path
import hashlib
import tempfile
import errno
import os
from huggingface_hub import hf_hub_download

ROOT = Path(os.environ.get('WHISPERPUNK_DATA_DIR', Path.home() / 'Library/Application Support/com.antonvice.murmur')) / 'models'
ROOT.mkdir(parents=True, exist_ok=True)
ARTIFACTS = [
    ('handy-computer/nemotron-3.5-asr-streaming-0.6b-gguf', '6d44e540bc31b0de1dbe174a3cea87f53a7f22fb', 'nemotron-3.5-asr-streaming-0.6b-Q8_0.gguf', '', 'b94545b313b3223fda7b2857a52681da813935c2127643d1e9ff0c23d988089c'),
    ('superwhisper/s1-mini-GGUF', '34add00a48a2e5d24e5a4ee5405a99620a3a240c', 's1-mini-q4_k_m.gguf', 's1-mini', '3b41ebe2502cbd03e811d5d16b022f5ab551eda58d62597d152f89535003c634'),
    ('superwhisper/s1-mini', '88f6b15896c73bbb13a3b596e0afe8ea0d5150b4', 'LICENSE', 's1-mini', 'f715982df6ce767ae64864d74b95644e5d658aab54717dbceeb252eb3cbcb421'),
    ('superwhisper/s1-mini', '88f6b15896c73bbb13a3b596e0afe8ea0d5150b4', 'NOTICE', 's1-mini', '4feae786f1766dc58e807bcae1e7bdd06bf3610a03a23d0621b6c6c4d05f2980'),
]
for repo, revision, filename, folder, sha in ARTIFACTS:
    target = ROOT / folder / filename
    target.parent.mkdir(parents=True, exist_ok=True)
    if not target.exists():
        source = hf_hub_download(repo, filename, revision=revision)
        with tempfile.TemporaryDirectory(dir=target.parent) as temporary:
            staging = Path(temporary) / filename
            source = Path(source).resolve(strict=True)
            with source.open('rb') as stream:
                if hashlib.file_digest(stream, 'sha256').hexdigest() != sha:
                    raise ValueError(f'Invalid artifact: {filename}')
            try:
                os.link(source, staging)
            except OSError as error:
                if error.errno != errno.EXDEV:
                    raise
                staging.symlink_to(source)
            staging.replace(target)
    with target.open('rb') as stream:
        if hashlib.file_digest(stream, 'sha256').hexdigest() != sha:
            raise ValueError(f'Invalid artifact: {filename}')
print('Models ready. Selflayer starts and stops its own model processes.')
