"""Try to add a key once over UDP. The process exits before any point is taken."""
import socket
import struct
import sys

color = sys.argv[1]
assert color in ('red', 'blue', 'visit')
header = struct.pack('!HHHH', 1, 0, 1, 0)
request = f'add seat 0 0 {len(color)} noreply\r\n{color}\r\n'.encode('ascii')
if color == 'visit':
    request = b'incr visits 1 noreply\r\n'
with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
    n = s.sendto(header + request, ('10.200.0.1', 11211))
    if n != len(header + request):
        sys.exit('short datagram')
print((header + request).hex())
