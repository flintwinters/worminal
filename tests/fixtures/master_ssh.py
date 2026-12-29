"""Run the installed peer protocol against the private test daemon."""
import os
import sys


def run(daemon):
    assert sys.argv[5:] == ['worminald', '--peer'], sys.argv
    os.execv(daemon, [str(daemon), '--peer'])
