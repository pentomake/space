set -eux
(cd proptest && ./gen-docs.sh std)
(cd proptest && ./gen-docs.sh nostd)
(cd book && ./gen-docs.sh)
