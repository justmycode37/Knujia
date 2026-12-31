require 'json'
# Holds jobs. More.
module App
  MAX = 3
  class Queue < Base
    attr_reader :items
    def initialize(a) = @a = a
    def next(wait: 1)
      go(wait) { |x| x }
    end
    def self.make; end
  end
end
